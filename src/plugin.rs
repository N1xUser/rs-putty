//! Helper programs that answer keyboard-interactive logins, with PuTTY's protocol.
use crate::{net::command, ssh::ask_all, transport::Front};
use anyhow::{Context, Result, bail, ensure};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, ChildStdout},
};

const INIT: u8 = 1;
const INIT_RESPONSE: u8 = 2;
const PROTOCOL: u8 = 3;
const ACCEPT: u8 = 4;
const REJECT: u8 = 5;
const SUCCESS: u8 = 6;
const FAILURE: u8 = 7;
const INIT_FAILURE: u8 = 8;
const SERVER_REQUEST: u8 = 20;
const SERVER_RESPONSE: u8 = 21;
const USER_REQUEST: u8 = 22;
const USER_RESPONSE: u8 = 23;

pub struct Plugin {
    _child: Child,
    input: ChildStdin,
    output: ChildStdout,
}
fn text(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u32).to_be_bytes());
    out.extend(s.as_bytes());
}
struct Fields<'a>(&'a [u8]);
impl Fields<'_> {
    fn number(&mut self) -> Result<u32> {
        let (head, rest) = self.0.split_first_chunk().context("Truncated message")?;
        self.0 = rest;
        Ok(u32::from_be_bytes(*head))
    }
    fn text(&mut self) -> Result<String> {
        let n = self.number()? as usize;
        let (head, rest) = self.0.split_at_checked(n).context("Truncated message")?;
        self.0 = rest;
        Ok(String::from_utf8_lossy(head).into_owned())
    }
    fn flag(&mut self) -> Result<bool> {
        let (head, rest) = self.0.split_first().context("Truncated message")?;
        self.0 = rest;
        Ok(*head != 0)
    }
}
impl Plugin {
    /// Starts the program. Returns the user name it suggests, if any.
    pub async fn start(line: &str, host: &str, port: u16, user: &str) -> Result<(Self, String)> {
        use std::process::Stdio;
        let mut child = command(line)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("Could not start the authentication plugin")?;
        let mut this = Self {
            input: child.stdin.take().unwrap(),
            output: child.stdout.take().unwrap(),
            _child: child,
        };
        let mut m = 2u32.to_be_bytes().to_vec();
        text(&mut m, host);
        m.extend(u32::from(port).to_be_bytes());
        text(&mut m, user);
        this.send(INIT, &m).await?;
        let (kind, body) = this.receive().await?;
        let mut f = Fields(&body);
        match kind {
            INIT_RESPONSE => {
                ensure!(
                    f.number()? <= 2,
                    "The authentication plugin uses a newer protocol"
                );
                let user = f.text()?;
                Ok((this, user))
            }
            INIT_FAILURE => bail!("Authentication plugin failed to start: {}", f.text()?),
            _ => bail!("Unexpected message from the authentication plugin"),
        }
    }
    async fn send(&mut self, kind: u8, body: &[u8]) -> Result<()> {
        let mut m = (body.len() as u32 + 1).to_be_bytes().to_vec();
        m.push(kind);
        m.extend(body);
        self.input.write_all(&m).await?;
        Ok(self.input.flush().await?)
    }
    async fn receive(&mut self) -> Result<(u8, Vec<u8>)> {
        let n = self
            .output
            .read_u32()
            .await
            .context("The authentication plugin ended")? as usize;
        ensure!(
            (1..1 << 20).contains(&n),
            "Invalid message from the authentication plugin"
        );
        let mut body = vec![0; n];
        self.output.read_exact(&mut body).await?;
        let kind = body.remove(0);
        Ok((kind, body))
    }
    /// Asks whether the plugin wants to handle keyboard-interactive.
    pub async fn accept(&mut self, front: &Arc<dyn Front>) -> Result<bool> {
        let mut m = vec![];
        text(&mut m, "keyboard-interactive");
        self.send(PROTOCOL, &m).await?;
        let (kind, body) = self.receive().await?;
        match kind {
            ACCEPT => Ok(true),
            REJECT => {
                let why = Fields(&body).text()?;
                if !why.is_empty() {
                    front.show(&format!(
                        "Authentication plugin declined to help: {why}\r\n"
                    ));
                }
                Ok(false)
            }
            _ => bail!("Unexpected message from the authentication plugin"),
        }
    }
    pub async fn finish(&mut self, success: bool) -> Result<()> {
        self.send(if success { SUCCESS } else { FAILURE }, &[])
            .await
    }
    pub async fn answer(
        &mut self,
        name: &str,
        instructions: &str,
        prompts: &[(String, bool)],
        front: &Arc<dyn Front>,
    ) -> Result<Vec<String>> {
        let mut m = vec![];
        text(&mut m, name);
        text(&mut m, instructions);
        text(&mut m, "");
        m.extend((prompts.len() as u32).to_be_bytes());
        for (prompt, echo) in prompts {
            text(&mut m, prompt);
            m.push(*echo as u8);
        }
        self.send(SERVER_REQUEST, &m).await?;
        loop {
            let (kind, body) = self.receive().await?;
            let mut f = Fields(&body);
            match kind {
                SERVER_RESPONSE => {
                    let count = f.number()?;
                    ensure!(
                        count as usize == prompts.len(),
                        "The authentication plugin answered another number of questions"
                    );
                    return (0..count).map(|_| f.text()).collect();
                }
                USER_REQUEST => {
                    let (name, instructions, _) = (f.text()?, f.text()?, f.text()?);
                    let mut prompts = vec![];
                    for _ in 0..f.number()? {
                        prompts.push((f.text()?, f.flag()?));
                    }
                    let answers = ask_all(&name, &instructions, &prompts, &mut None, front).await?;
                    let mut m = (answers.len() as u32).to_be_bytes().to_vec();
                    for answer in answers {
                        text(&mut m, &answer);
                    }
                    self.send(USER_RESPONSE, &m).await?;
                }
                _ => bail!("Unexpected message from the authentication plugin"),
            }
        }
    }
}
