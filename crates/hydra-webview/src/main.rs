//! A hidden page that the launcher drives over the standard streams: one JSON
//! request per line, one JSON answer per line. WebKitGTK is only in this
//! program, which runs in the sandbox with a home of its own.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = linux::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::cell::Cell;
    use std::io::{self, BufRead, Write};
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use gtk::prelude::*;
    use serde::Deserialize;
    use wry::WebViewBuilderExtUnix;

    /// The same as in `hydra_downloads::hosters::page`.
    #[derive(Deserialize)]
    enum Request {
        Load(String),
        Eval(String),
    }

    fn pump() {
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
    }

    fn reply(result: Result<String, String>) -> io::Result<()> {
        let mut out = io::stdout().lock();
        serde_json::to_writer(&mut out, &result)?;
        out.write_all(b"\n")?;
        out.flush()
    }

    pub fn run() -> anyhow::Result<()> {
        gtk::glib::set_prgname(Some("hydralauncher"));
        gtk::init()?;
        let window = gtk::OffscreenWindow::new();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_size_request(800, 600);
        window.add(&content);
        window.show_all();

        let finished = Rc::new(Cell::new(false));
        let on_finished = finished.clone();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut context = wry::WebContext::new(home.map(|home| home.join("page")));
        let webview = wry::WebViewBuilder::new_with_web_context(&mut context)
            .with_url("about:blank")
            .with_devtools(false)
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_on_page_load_handler(move |event, url| {
                if matches!(event, wry::PageLoadEvent::Finished) && url != "about:blank" {
                    on_finished.set(true);
                }
            })
            .build_gtk(&content)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        content.show_all();

        let (sender, requests) = mpsc::channel();
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                let Ok(request) = serde_json::from_str::<Request>(&line) else {
                    break;
                };
                if sender.send(request).is_err() {
                    break;
                }
            }
        });

        let mut loading = false;
        loop {
            pump();
            if loading && finished.replace(false) {
                loading = false;
                reply(Ok(String::new()))?;
            }
            match requests.try_recv() {
                Ok(Request::Load(url)) => {
                    finished.set(false);
                    match webview.load_url(&url) {
                        Ok(()) => loading = true,
                        Err(error) => reply(Err(error.to_string()))?,
                    }
                }
                Ok(Request::Eval(script)) => {
                    let answered = webview.evaluate_script_with_callback(&script, |value| {
                        let _ = reply(Ok(value));
                    });
                    if let Err(error) = answered {
                        reply(Err(error.to_string()))?;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(8)),
            }
        }

        // lets WebKit write its cookies
        drop(webview);
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            pump();
            std::thread::sleep(Duration::from_millis(8));
        }
        Ok(())
    }
}
