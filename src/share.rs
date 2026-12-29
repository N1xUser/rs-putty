//! Several windows over one SSH connection. The first window serves the others
//! through a private named pipe that speaks SSH itself.
use crate::{
    Profile,
    net::Stream,
    pipe,
    ssh::{Connection, Target},
};
use anyhow::Result;
use russh::{
    Channel, ChannelId, ChannelMsg,
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
};
use std::{sync::Arc, sync::atomic::Ordering, time::Duration};
use tokio::io::copy_bidirectional;

fn name(p: &Profile) -> String {
    let (host, port) = p.logical();
    pipe::name(
        "rs-putty-connshare",
        &format!("{}@{}:{port}", p.user, host.to_ascii_lowercase()),
    )
}
/// Connects to a window that already has this connection open.
pub async fn join(p: &Profile) -> Result<Option<Stream>> {
    Ok(pipe::connect(&name(p))
        .await?
        .map(|s| Box::new(s) as Stream))
}
/// Whether another window or tool offers this connection.
pub async fn exists(p: &Profile) -> bool {
    matches!(pipe::connect(&name(p)).await, Ok(Some(_)))
}
/// Offers this connection to later windows.
pub fn serve(p: &Profile, c: Connection) -> Result<()> {
    let name = name(p);
    let mut waiting = pipe::server(&name, true)?;
    let config = Arc::new(server::Config {
        keys: vec![russh::keys::PrivateKey::random(
            &mut rand::rng(),
            russh::keys::Algorithm::Ed25519,
        )?],
        auth_rejection_time: Duration::ZERO,
        inactivity_timeout: None,
        ..Default::default()
    });
    c.shared.front.event("Sharing this connection");
    tokio::spawn(async move {
        while !c.handle.is_closed() {
            match tokio::time::timeout(Duration::from_secs(1), waiting.connect()).await {
                Err(_) => continue,
                Ok(Err(_)) => break,
                Ok(Ok(())) => {}
            }
            let Ok(next) = pipe::server(&name, false) else {
                break;
            };
            let stream = std::mem::replace(&mut waiting, next);
            let (config, link) = (config.clone(), c.clone());
            c.shared.front.event("Another window uses this connection");
            c.shared.spawn(async move {
                let handler = Window {
                    c: link.clone(),
                    ports: vec![],
                };
                let _ = server::run_stream(config, stream, handler).await?.await;
                link.shared
                    .front
                    .event("A window stopped using this connection");
                Ok(())
            });
        }
    });
    Ok(())
}
/// One of the other windows.
struct Window {
    c: Connection,
    ports: Vec<(String, u32)>,
}
impl Drop for Window {
    fn drop(&mut self) {
        let mut remote = self.c.shared.remote.lock().unwrap();
        for (address, port) in self.ports.drain(..) {
            remote.remove(&port);
            let handle = self.c.handle.clone();
            tokio::spawn(async move { handle.cancel_tcpip_forward(address, port).await });
        }
    }
}
/// Moves one terminal or command between the window and the server.
async fn pump(
    mut down: Channel<Msg>,
    mut up: Channel<russh::client::Msg>,
    handle: server::Handle,
    c: Connection,
) -> Result<()> {
    let id = down.id();
    loop {
        tokio::select! {
            m = down.wait() => match m {
                None => break,
                Some(ChannelMsg::Close) => break,
                Some(ChannelMsg::Data { data }) => up.data_bytes(data).await?,
                Some(ChannelMsg::ExtendedData { data, ext }) => up.extended_data_bytes(ext, data).await?,
                Some(ChannelMsg::Eof) => up.eof().await?,
                Some(ChannelMsg::RequestPty { term, col_width, row_height, pix_width, pix_height, terminal_modes, .. }) =>
                    up.request_pty(true, &term, col_width, row_height, pix_width, pix_height, &terminal_modes).await?,
                Some(ChannelMsg::RequestShell { .. }) => up.request_shell(true).await?,
                Some(ChannelMsg::Exec { command, .. }) => up.exec(true, command).await?,
                Some(ChannelMsg::RequestSubsystem { name, .. }) => up.request_subsystem(true, name).await?,
                Some(ChannelMsg::SetEnv { variable_name, variable_value, .. }) =>
                    up.set_env(true, variable_name, variable_value).await?,
                Some(ChannelMsg::WindowChange { col_width, row_height, pix_width, pix_height }) =>
                    up.window_change(col_width, row_height, pix_width, pix_height).await?,
                Some(ChannelMsg::Signal { signal }) => up.signal(signal).await?,
                Some(ChannelMsg::RequestX11 { .. }) => match c.x11() {
                    Ok((cookie, screen)) =>
                        up.request_x11(true, false, "MIT-MAGIC-COOKIE-1", cookie, screen).await?,
                    Err(_) => { let _ = handle.channel_failure(id).await; }
                },
                Some(ChannelMsg::AgentForward { .. }) => {
                    c.shared.agent.store(true, Ordering::SeqCst);
                    up.agent_forward(false).await?;
                }
                Some(_) => {}
            },
            m = up.wait() => match m {
                None | Some(ChannelMsg::Close) => {
                    let _ = handle.close(id).await;
                    break;
                }
                Some(ChannelMsg::Data { data }) => down.data_bytes(data).await?,
                Some(ChannelMsg::ExtendedData { data, ext }) => down.extended_data_bytes(ext, data).await?,
                Some(ChannelMsg::Eof) => down.eof().await?,
                Some(ChannelMsg::Success) => { let _ = handle.channel_success(id).await; }
                Some(ChannelMsg::Failure) => { let _ = handle.channel_failure(id).await; }
                Some(ChannelMsg::ExitStatus { exit_status }) => { let _ = handle.exit_status_request(id, exit_status).await; }
                Some(ChannelMsg::ExitSignal { signal_name, core_dumped, error_message, lang_tag }) => {
                    let _ = handle.exit_signal_request(id, signal_name, core_dumped, error_message, lang_tag).await;
                }
                Some(_) => {}
            }
        }
    }
    let _ = up.close().await;
    Ok(())
}
impl server::Handler for Window {
    type Error = anyhow::Error;
    // The pipe already proved that both ends belong to the same user
    async fn auth_none(&mut self, _: &str) -> Result<Auth> {
        Ok(Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        session: &mut Session,
    ) -> Result<()> {
        let up = self.c.handle.channel_open_session().await?;
        reply.accept().await;
        let (handle, c) = (session.handle(), self.c.clone());
        self.c.shared.spawn(pump(channel, up, handle, c));
        Ok(())
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        from: &str,
        from_port: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<()> {
        // A refused destination only affects this channel
        if let Ok(up) = self
            .c
            .handle
            .channel_open_direct_tcpip(host, port, from, from_port)
            .await
        {
            reply.accept().await;
            self.c.shared.spawn(async move {
                copy_bidirectional(&mut channel.into_stream(), &mut up.into_stream()).await?;
                Ok(())
            });
        }
        Ok(())
    }
    async fn agent_request(&mut self, _: ChannelId, _: &mut Session) -> Result<bool> {
        Ok(true)
    }
    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool> {
        let Ok(given) = self.c.handle.tcpip_forward(address, *port).await else {
            return Ok(false);
        };
        if *port == 0 {
            *port = given;
        }
        self.ports.push((address.into(), *port));
        self.c.shared.remote.lock().unwrap().insert(
            *port,
            Target::Shared(session.handle(), address.into(), *port),
        );
        Ok(true)
    }
    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _: &mut Session,
    ) -> Result<bool> {
        self.ports.retain(|(_, p)| *p != port);
        self.c.shared.remote.lock().unwrap().remove(&port);
        Ok(self
            .c
            .handle
            .cancel_tcpip_forward(address, port)
            .await
            .is_ok())
    }
}
