pub mod frame;
pub mod messages;
pub mod vec3;
pub mod weather;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use rand::{Rng, SeedableRng, rng, rngs::SmallRng};
use russh::server::{Handle, Msg, Server as _, Session};
use russh::*;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};

use crate::messages::{generate_error, generate_message};

#[tokio::main]
async fn main() {
    let config = russh::server::Config {
        inactivity_timeout: Some(std::time::Duration::from_secs(3600)),
        auth_rejection_time: std::time::Duration::from_secs(3),
        auth_rejection_time_initial: Some(std::time::Duration::from_secs(0)),
        keys: vec![russh::keys::PrivateKey::from_openssh(include_bytes!("../key")).unwrap()],
        ..Default::default()
    };
    let config = Arc::new(config);
    let mut sh = SshClientManager::new();

    let socket = TcpListener::bind(("0.0.0.0", 3022)).await.unwrap();
    let server = sh.run_on_socket(config, &socket);
    println!("someting oce it started up");
    server.await.unwrap()
}

struct SshClientManager {}
impl SshClientManager {
    pub fn new() -> Self {
        SshClientManager {}
    }
}

struct SshClientHandler {
    sessions: Vec<SessionHandlerWrapper>,
    ip: IpAddr,
    user: String,
}
struct SessionHandlerWrapper {
    session_handler: SessionHandler,
    data: SessionData,
}
#[derive(Clone)]
struct SessionData {
    user: String,
    chanel_id: ChannelId,
    ip: IpAddr,
    exit_window: Arc<RwLock<bool>>,
}
enum SessionHandler {
    NonPty(NonPtyHandler),
    Pty(PtyHandler),
}
impl SshClientHandler {
    pub fn new(ip: IpAddr) -> Self {
        SshClientHandler {
            sessions: Vec::new(),
            ip,
            user: String::new(),
        }
    }
}

pub struct PtyData {
    _term: String,
    col_width: u32,
    row_height: u32,
    pix_width: u32,
    pix_height: u32,
    _modes: Vec<(Pty, u32)>,
}

impl server::Server for SshClientManager {
    type Handler = SshClientHandler;
    fn new_client(&mut self, addr: Option<std::net::SocketAddr>) -> SshClientHandler {
        SshClientHandler::new(addr.unwrap().ip())
    }
    fn handle_session_error(&mut self, _error: <Self::Handler as russh::server::Handler>::Error) {
        eprintln!("Session error: {_error:#?}");
    }
}

impl server::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.sessions.push(SessionHandlerWrapper {
            session_handler: SessionHandler::NonPty(NonPtyHandler::new(
                session.handle(),
                channel.id(),
            )),
            data: SessionData {
                chanel_id: channel.id(),
                user: self.user.clone(),
                ip: self.ip.clone(),
                exit_window: Arc::new(RwLock::new(false)),
            },
        });
        Ok(true)
    }
    async fn auth_none(&mut self, user: &str) -> Result<server::Auth, Self::Error> {
        self.user = user.to_string();
        Ok(server::Auth::Accept)
    }
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        col_width: u32,
        row_height: u32,
        pix_width: u32,
        pix_height: u32,
        modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let session_handler_wrapper = self
            .sessions
            .iter_mut()
            .find(|x| x.data.chanel_id == channel)
            .unwrap();
        let pty_data = PtyData {
            _term: term.to_string(),
            col_width,
            row_height,
            pix_width,
            pix_height,
            _modes: modes.to_vec(),
        };
        match &session_handler_wrapper.session_handler {
            SessionHandler::NonPty(npty) => {
                npty.task_handle.abort();
                session_handler_wrapper.session_handler = SessionHandler::Pty(PtyHandler::new(
                    pty_data,
                    session.handle(),
                    session_handler_wrapper.data.clone(),
                ))
            }
            SessionHandler::Pty(pty) => {
                *pty.data.lock().await = pty_data;
            }
        }
        Ok(())
    }
    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        col_width: u32,
        row_height: u32,
        pix_width: u32,
        pix_height: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let session_handler_wrapper = self
            .sessions
            .iter_mut()
            .find(|x| x.data.chanel_id == channel)
            .unwrap();
        if let SessionHandler::Pty(pty) = &session_handler_wrapper.session_handler {
            let mut lock = pty.data.lock().await;
            lock.col_width = col_width;
            lock.row_height = row_height;
            lock.pix_width = pix_width;
            lock.pix_height = pix_height;
        }
        Ok(())
    }
    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let session_handler_wrapper = self
            .sessions
            .iter()
            .find(|x| x.data.chanel_id == channel)
            .unwrap();
        if data == [3] {
            let session_handle = session.handle();
            match &session_handler_wrapper.session_handler {
                SessionHandler::NonPty(_) => {
                    panic!();
                }
                SessionHandler::Pty(_) => {
                    let exit_window = *session_handler_wrapper.data.exit_window.read().await;
                    tokio::spawn(async move {
                        session_handle
                            .data(
                                channel,
                                CryptoVec::from(format!(
                                    "\x1b[0m\x1b[?25h{}",
                                    match exit_window {
                                        true => "\x1b[?1049l",
                                        false => "",
                                    }
                                )),
                            )
                            .await
                            .unwrap();
                        sleep(Duration::from_millis(1)).await;
                        session_handle.close(channel).await.unwrap();
                    });
                }
            }
            return Ok(());
        }
        Ok(())
    }
}
struct NonPtyHandler {
    task_handle: JoinHandle<()>,
}
impl NonPtyHandler {
    pub fn new(session: Handle, channel: ChannelId) -> Self {
        NonPtyHandler {
            task_handle: tokio::spawn(async move {
                session
                    .data(
                        channel,
                        CryptoVec::from(format!("waiting for ssh client to request pty...\n\r")),
                    )
                    .await
                    .unwrap();
            }),
        }
    }
}
struct PtyHandler {
    data: Arc<Mutex<PtyData>>,
    _task_handle: JoinHandle<()>,
}
impl PtyHandler {
    pub fn new(data: PtyData, session: Handle, session_data: SessionData) -> Self {
        let data = Arc::new(Mutex::new(data));
        PtyHandler {
            data: data.clone(),
            _task_handle: tokio::spawn(async move {
                match session_data.user.as_str() {
                    "virus" => {
                        let _ = status_mmessages(session, session_data.chanel_id).await;
                    }
                    "weather" => {
                        let _ = weather::weather(
                            session,
                            session_data.chanel_id,
                            data,
                            &session_data.user,
                            session_data.ip,
                        )
                        .await;
                    }
                    _ => {
                        let _ = help(session, session_data.chanel_id, &session_data.user).await;
                    }
                }
            }),
        }
    }
}
async fn help(session: Handle, channel: ChannelId, username: &str) -> Result<(), CryptoVec> {
    session
        .data(channel, CryptoVec::from(format!("Hello!\n\rThis server uses the ssh username as a way to communicate what should be sent. You have connected with the username \"{username}\". If this is your actual name, don't worry, it won't be saved / logged / sent anywhere.\n\rpossible usernames include:\n\r\"virus\"\n\r\"weather\"\n\r")))
        .await?;
    sleep(Duration::from_millis(1)).await;
    session.close(channel).await.unwrap();
    Ok(())
}
async fn status_mmessages(session: Handle, channel: ChannelId) -> Result<(), CryptoVec> {
    // 51
    session
        .data(
            channel,
            CryptoVec::from(format!("\x1b[?1049h\x1b[?25l\x1b[2J\x1b[0;0H")),
        )
        .await?;
    let mut rng = SmallRng::from_rng(&mut rng());
    let mut msgt = 0;
    let mut count = 0;
    loop {
        let duration = rng.random_range::<f64, _>(0.0..1.0).powi(10) * 5.0;
        let start = Instant::now();
        if count == 0 {
            msgt = rng.random_range(0..=2);
        }
        match msgt {
            0 => match rng.random_range(0.0..1.0) {
                ..0.8 => {
                    let message = &format!(
                        "[      ] {}.",
                        generate_message(rng.random_range(0.0..1.0) < 0.5)
                    );
                    session
                        .data(channel, CryptoVec::from(format!("\x1b[0m{}", message)))
                        .await?;
                    while start.elapsed().as_millis() < (duration * 1000.0) as u128 {
                        sleep(Duration::from_millis(30)).await;
                        let anim = vec![
                            "\x1b[91m*\x1b[31m*    ",
                            "\x1b[31m*\x1b[91m*\x1b[31m*   ",
                            " \x1b[31m*\x1b[91m*\x1b[31m*  ",
                            "  \x1b[31m*\x1b[91m*\x1b[31m* ",
                            "   \x1b[31m*\x1b[91m*\x1b[31m*",
                            "    \x1b[31m*\x1b[91m*",
                            "   \x1b[31m*\x1b[91m*\x1b[31m*",
                            "  \x1b[31m*\x1b[91m*\x1b[31m* ",
                            " \x1b[31m*\x1b[91m*\x1b[31m*  ",
                            "\x1b[31m*\x1b[91m*\x1b[31m*   ",
                        ];
                        session
                            .data(
                                channel,
                                CryptoVec::from(format!(
                                    "\x1b[2G{}",
                                    anim[start.elapsed().as_millis() as usize / 250 % anim.len()]
                                )),
                            )
                            .await?;
                    }
                    session
                        .data(
                            channel,
                            CryptoVec::from(match rng.random_range(0.0..1.0) {
                                0.0..0.95 => {
                                    format!("\x1b[32m\x1b[2G  OK  \n\r")
                                }
                                _ => {
                                    format!("\x1b[31m\x1b[2GFAILED\n\r")
                                }
                            }),
                        )
                        .await?;
                }
                0.8..0.9 => {
                    let message = &format!(
                        "         {}...",
                        generate_message(rng.random_range(0.0..1.0) < 0.5)
                    );
                    session
                        .data(channel, CryptoVec::from(format!("\x1b[0m{}\n\r", message)))
                        .await?;
                }
                0.9.. => {
                    let message = &format!(
                        "[\x1b[31mFAILED\x1b[37m] {}.",
                        generate_error(rng.random_range(0.0..1.0) < 0.5)
                    );
                    session
                        .data(channel, CryptoVec::from(format!("\x1b[0m{}\n\r", message)))
                        .await?;
                }
                _=>panic!()
            },
            1 => {
                let message = &format!("{}...  ", generate_message(false));
                session
                    .data(channel, CryptoVec::from(format!("\x1b[0m{}", message)))
                    .await?;
                while start.elapsed().as_millis() < (duration * 1000.0) as u128 {
                    sleep(Duration::from_millis(
                        (rng.random_range::<f32, _>(0.0..1.0).powi(5) * 200.0).max(30.0) as u64,
                    ))
                    .await;
                    session
                        .data(
                            channel,
                            CryptoVec::from(format!(
                                "\x1b[0m\x1b[{}G\x1b[0K{}%",
                                message.len(),
                                ((start.elapsed().as_millis() as f64) / (1000.0 * duration) * 100.0)
                                    as u128
                            )),
                        )
                        .await?;
                }
                session
                    .data(
                        channel,
                        CryptoVec::from(
                            format!("\x1b[32m\x1b[{}G\x1b[0Kdone!\n\r", message.len(),),
                        ),
                    )
                    .await?;
            }
            2 => {
                let message = &format!("{}...  ", generate_message(false));
                session
                    .data(channel, CryptoVec::from(format!("\x1b[0m{}", message)))
                    .await?;
                sleep(Duration::from_millis((duration * 1000.0) as u64)).await;
                session
                    .data(channel, CryptoVec::from(format!("\n\r")))
                    .await?;
            }
            _ => panic!(),
        }
        count += 1;
    }
}
