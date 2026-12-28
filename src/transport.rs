use crate::{Confirm, Profile, Protocol, connect_with};
use anyhow::{Result, bail};
use russh::ChannelMsg;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc::Receiver,
    time::{Duration, timeout},
};
use zeroize::Zeroizing;

pub enum Input {
    Data(Vec<u8>),
    Size(u16, u16),
}
pub enum Output {
    Ready,
    Data(Vec<u8>),
}

pub async fn run(
    p: Profile,
    password: impl FnOnce() -> Result<Zeroizing<String>>,
    size: (u16, u16),
    mut input: Receiver<Input>,
    mut emit: impl FnMut(Output) -> Result<()>,
    confirm: Confirm,
) -> Result<()> {
    p.validate()?;
    if p.protocol == Protocol::Ssh {
        let session = connect_with(&p, password, confirm).await?;
        let mut ch = session.channel_open_session().await?;
        if !p.options.no_pty {
            ch.request_pty(
                true,
                &p.options.terminal,
                size.0.into(),
                size.1.into(),
                0,
                0,
                &[],
            )
            .await?;
        }
        if p.options.command.is_empty() {
            ch.request_shell(true).await?;
        } else {
            ch.exec(true, p.options.command.as_str()).await?;
        }
        emit(Output::Ready)?;
        loop {
            tokio::select! {
                event=input.recv()=>match event{
                    None=>{ch.close().await?;break},
                    Some(Input::Data(v))=>ch.data(v.as_slice()).await?,
                    Some(Input::Size(w,h))=>if !p.options.no_pty{ch.window_change(w.into(),h.into(),0,0).await?}
                },
                msg=ch.wait()=>match msg{
                    Some(ChannelMsg::Data{data}|ChannelMsg::ExtendedData{data,..})=>emit(Output::Data(data.to_vec()))?,
                    Some(ChannelMsg::Failure)=>bail!("The server rejected the interactive terminal."),
                    Some(ChannelMsg::ExitStatus{exit_status}) if exit_status!=0=>bail!("Remote exit code: {exit_status}"),
                    Some(ChannelMsg::Close)|None=>break,
                    _=>{}
                }
            }
        }
        return Ok(());
    }
    let mut buf = [0; 16384];
    if p.protocol == Protocol::Serial {
        let mut port = serialport::new(p.host, p.port)
            .data_bits(
                serialport::DataBits::try_from(p.options.data_bits)
                    .map_err(|_| anyhow::anyhow!("Invalid serial data bits"))?,
            )
            .stop_bits(
                serialport::StopBits::try_from(p.options.stop_bits)
                    .map_err(|_| anyhow::anyhow!("Invalid serial stop bits"))?,
            )
            .flow_control(match p.options.flow {
                1 => serialport::FlowControl::Software,
                2 => serialport::FlowControl::Hardware,
                _ => serialport::FlowControl::None,
            })
            .parity(match p.options.parity {
                1 => serialport::Parity::Odd,
                2 => serialport::Parity::Even,
                _ => serialport::Parity::None,
            })
            .timeout(Duration::from_millis(30))
            .open()?;
        emit(Output::Ready)?;
        loop {
            match input.try_recv() {
                Ok(Input::Data(v)) => port.write_all(&v)?,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
                _ => {}
            }
            match port.read(&mut buf) {
                Ok(n) if n != 0 => emit(Output::Data(buf[..n].to_vec()))?,
                Err(e) if e.kind() != std::io::ErrorKind::TimedOut => return Err(e.into()),
                _ => {}
            }
        }
        return Ok(());
    }
    let mut stream = timeout(
        Duration::from_secs(15),
        tokio::net::TcpStream::connect((p.host.as_str(), p.port as u16)),
    )
    .await??;
    stream.set_nodelay(p.options.nodelay)?;
    let mut telnet = Telnet::default();
    emit(Output::Ready)?;
    loop {
        tokio::select! {
            event=input.recv()=>match event{
                None=>break,
                Some(Input::Data(mut v))=>{
                    if p.protocol==Protocol::Telnet{v=escape_iac(&v);}
                    stream.write_all(&v).await?
                }
                _=>{}
            },
            read=stream.read(&mut buf)=>{
                let n=read?;
                if n==0{break}
                let data=if p.protocol==Protocol::Telnet{
                    let (data,reply)=telnet.decode(&buf[..n]);
                    stream.write_all(&reply).await?;
                    data
                }else{buf[..n].to_vec()};
                if !data.is_empty(){emit(Output::Data(data))?;}
            }
        }
    }
    Ok(())
}

fn escape_iac(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    for &byte in input {
        out.push(byte);
        if byte == 255 {
            out.push(byte)
        }
    }
    out
}
#[derive(Default)]
struct Telnet {
    state: u8,
}
impl Telnet {
    fn decode(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut text = vec![];
        let mut reply = vec![];
        for &b in bytes {
            self.state = match (self.state, b) {
                (0, 255) => 255,
                (0, _) | (255, 255) => {
                    text.push(b);
                    0
                }
                (255, 250..=254) => b,
                (250, 255) => 1,
                (250, _) => 250,
                (1, 240) => 0,
                (1, _) => 250,
                (251, _) => {
                    reply.extend([255, if matches!(b, 1 | 3) { 253 } else { 254 }, b]);
                    0
                }
                (253, _) => {
                    reply.extend([255, if b == 3 { 251 } else { 252 }, b]);
                    0
                }
                _ => 0,
            }
        }
        (text, reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_telnet() {
        let mut t = Telnet::default();
        assert_eq!(t.decode(&[65, 255, 251]), (vec![65], vec![]));
        assert_eq!(
            t.decode(&[1, 255, 250, 5, 4, 255, 240, 66, 255, 255]),
            (vec![66, 255], vec![255, 253, 1])
        );
        assert_eq!(escape_iac(&[1, 255, 2]), vec![1, 255, 255, 2]);
    }
    #[tokio::test]
    async fn raw_loopback() -> Result<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let profile = Profile {
            protocol: Protocol::Raw,
            host: "127.0.0.1".into(),
            port: listener.local_addr()?.port().into(),
            ..Profile::default()
        };
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        tx.send(Input::Data(b"echo".to_vec())).await.unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = [0; 4];
            socket.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"echo");
            socket.write_all(b"\x1b[32mOK").await.unwrap();
        });
        let screen = std::cell::RefCell::new(vt100::Parser::new(24, 80, 0));
        run(
            profile,
            || Ok(Zeroizing::default()),
            (80, 24),
            rx,
            |ev| {
                if let Output::Data(v) = ev {
                    screen.borrow_mut().process(&v)
                }
                Ok(())
            },
            Box::new(|_| false),
        )
        .await?;
        server.await?;
        assert_eq!(screen.borrow().screen().contents(), "OK");
        Ok(())
    }
}
