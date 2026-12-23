//! The hidden page of FuckingFast on Linux. `hydra-webview` holds the browser
//! engine and runs in the sandbox: it has the Internet and a display, a home of
//! its own, and nothing of the user.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use hydra_sandbox::launch::{self, Launch, Output};
use hydra_sandbox::paths::HostDirs;
use hydra_sandbox::registry::{Kind, Running};
use hydra_sandbox::settings::Settings;
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout, timeout_at};

use super::fuckingfast::{Browser, PAGE_TIMEOUT};

/// An answer is a link or a small object.
const MAX_REPLY: u64 = 1 << 20;

type Reply = Result<String, String>;

#[derive(Serialize)]
enum Request {
    Load(String),
    Eval(String),
}

enum Message {
    Load(String, oneshot::Sender<Result<(), String>>),
    Eval(String, oneshot::Sender<Reply>),
    Close,
    CloseWhenIdle(Duration),
}

pub struct PageBrowser(mpsc::UnboundedSender<Message>);

impl Browser for PageBrowser {
    fn load(&self, url: String) -> oneshot::Receiver<Result<(), String>> {
        let (sender, receiver) = oneshot::channel();
        let _ = self.0.send(Message::Load(url, sender));
        receiver
    }

    fn eval(&self, script: String) -> oneshot::Receiver<Reply> {
        let (sender, receiver) = oneshot::channel();
        let _ = self.0.send(Message::Eval(script, sender));
        receiver
    }

    fn close(&self) {
        let _ = self.0.send(Message::Close);
    }

    fn close_when_idle(&self, after: Duration) {
        let _ = self.0.send(Message::CloseWhenIdle(after));
    }
}

/// The page starts with the first `load`.
pub fn browser(dirs: HostDirs) -> io::Result<Arc<PageBrowser>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (sender, messages) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("hoster-page".into())
        .spawn(move || runtime.block_on(serve(messages, &dirs)))?;
    Ok(Arc::new(PageBrowser(sender)))
}

struct Page {
    running: Arc<Running>,
    input: pipe::Sender,
    output: BufReader<pipe::Receiver>,
}

impl Drop for Page {
    fn drop(&mut self) {
        // The end of its input asks the page to save its cookies and end.
        let running = self.running.clone();
        std::thread::spawn(move || {
            if running.wait_timeout(Duration::from_secs(2)).is_none() {
                running.kill();
            }
        });
    }
}

impl Page {
    fn start(dirs: &HostDirs) -> io::Result<Page> {
        let program = hydra_sandbox::helper::program("hydra-webview")?;
        let (stdin, input) = io::pipe()?;
        let (output, stdout) = io::pipe()?;
        let null = std::fs::File::options().write(true).open("/dev/null")?;
        let variables = [
            "WEBKIT_DISABLE_DMABUF_RENDERER",
            "WEBKIT_DISABLE_COMPOSITING_MODE",
        ];
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty());
        let running = launch::spawn(
            Launch {
                kind: Kind::Helper,
                id: "webview".into(),
                settings: Settings::default(),
                command: program.clone(),
                args: Vec::new(),
                variables: variables.map(|name| (name.into(), "1".into())).into(),
                working_dir: "/".into(),
                read_write: Vec::new(),
                prefix: None,
                read_only: vec![program],
                files: Vec::new(),
                home: None,
                hide_x11: wayland,
                input: Some(stdin.into()),
                output: Output::Streams {
                    stdout: stdout.into(),
                    stderr: null.into(),
                },
                host_environment: Vec::new(),
            },
            dirs,
        )
        .map_err(io::Error::other)?;
        Ok(Page {
            running,
            input: pipe::Sender::from_owned_fd(input.into())?,
            output: BufReader::new(pipe::Receiver::from_owned_fd(output.into())?),
        })
    }

    async fn exchange(&mut self, request: Request) -> io::Result<Reply> {
        let mut line = serde_json::to_vec(&request)?;
        line.push(b'\n');
        self.input.write_all(&line).await?;
        let mut reply = Vec::new();
        let mut limited = (&mut self.output).take(MAX_REPLY);
        limited.read_until(b'\n', &mut reply).await?;
        if reply.last() != Some(&b'\n') {
            return Err(io::Error::other("the page ended or its answer is too long"));
        }
        Ok(serde_json::from_slice(&reply)?)
    }
}

async fn serve(mut messages: mpsc::UnboundedReceiver<Message>, dirs: &HostDirs) {
    let mut page = None;
    let mut idle = None;
    loop {
        let message = match idle {
            Some(deadline) => match timeout_at(deadline, messages.recv()).await {
                Ok(message) => message,
                Err(_) => Some(Message::Close),
            },
            None => messages.recv().await,
        };
        idle = None;
        match message {
            Some(Message::Load(url, mut sender)) => {
                if page.is_none() {
                    match Page::start(dirs) {
                        Ok(started) => page = Some(started),
                        Err(error) => {
                            let _ = sender.send(Err(error.to_string()));
                            continue;
                        }
                    }
                }
                let answer = ask(&mut page, Request::Load(url), sender.closed()).await;
                let _ = sender.send(answer.map(drop));
            }
            Some(Message::Eval(script, mut sender)) => {
                let answer = ask(&mut page, Request::Eval(script), sender.closed()).await;
                let _ = sender.send(answer);
            }
            Some(Message::CloseWhenIdle(after)) => idle = Some(Instant::now() + after),
            Some(Message::Close) => page = None,
            None => break,
        }
    }
}

/// After an error the page is closed: an old answer could still arrive.
async fn ask(
    page: &mut Option<Page>,
    request: Request,
    cancelled: impl Future<Output = ()>,
) -> Reply {
    let open = page.as_mut().ok_or("the page is not open")?;
    let result = tokio::select! {
        result = timeout(PAGE_TIMEOUT, open.exchange(request)) => {
            result.map_err(io::Error::from).flatten()
        }
        () = cancelled => Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled")),
    };
    result.unwrap_or_else(|error| {
        log::warn!("[FuckingFast] the page stopped: {error}");
        *page = None;
        Err(error.to_string())
    })
}
