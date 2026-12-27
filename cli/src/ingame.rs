//! `vimp ingame`: the launcher's own page, drawn inside the game (F2, and Escape > VI:MP). vimp.dll starts it the first time
//! (client/launcherpage.cpp) and keeps it for the next ones. It is the page of window.rs, served by the same code and
//! answered by the same `Host`. Chromium (CEF) draws it, in a program that does nothing else (launcher_page.rs), and its
//! picture goes to the game the way the server's pages do (nui_surface.rs). Only a build by hand without `nui-cef\` draws
//! it with WebView2, in a window off the screen.
//!
//! A server must never reach it: it can start programs, change settings and see the saved servers. So it is a process
//! and a browser profile of its own, apart from the ones of the server's pages, and it talks with the game and with the
//! program that draws it over standard input and output, which only the process that started each one holds. No port, no
//! name to look for.
//!
//! One message a line (pipe_line.rs):
//!   game -> here: open | close | join_failed why
//!   here -> game: hello | surface section w h frame_event input_section input_event | close | fail why | log text
//!                 | join addr name profile known(0/1) password

use std::io::{BufRead, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tao::dpi::{PhysicalPosition, PhysicalSize};
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::WindowBuilder;
use wry::http::Request;
use wry::{WebContext, WebViewBuilder, WebViewBuilderExtWindows};

use crate::nui;
use crate::nui_surface::{Announce, Capture, InputEvent, InputRing, Translator, MIN_PICTURE_INTERVAL_100NS};
use crate::pipe_line::{line, parse};
use crate::window::{serve, Host, UserEvent};

const PAGE: &str = "http://vimp.localhost/launcher/index.html";
/// The game waits a little longer than this for the first picture before it opens its own menu instead.
const FIRST_PICTURE_WAIT: Duration = Duration::from_secs(10);
/// The size the page is laid out for (launcher.css), in its own pixels: a game's window smaller than this gets it smaller.
const PAGE_MIN: (f64, f64) = (1100.0, 640.0);

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "user32")]
extern "system" {
    fn GetClientRect(hwnd: isize, r: *mut Rect) -> i32;
    fn IsWindow(hwnd: isize) -> i32;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    fn GetDoubleClickTime() -> u32;
}

const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;

pub(crate) enum Ev {
    /// The game said this.
    Said(Vec<String>),
    Input(Vec<InputEvent>),
    Tick,
    /// The program that draws the page said this.
    Page(Vec<String>),
    /// That program is gone.
    PageGone,
    /// The game is gone.
    Quit,
}

/// Tells the game. A game that is gone is noticed by the thread that reads it.
pub(crate) fn say(cmd: &str, fields: &[&str]) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", line(cmd, fields)).and_then(|()| out.flush());
}

/// The page's device pixel ratio in a game window of `w` x `h`: the monitor's, or less when the page would not fit.
fn page_scale(monitor: f64, w: i32, h: i32) -> f64 {
    monitor.min(w as f64 / PAGE_MIN.0).min(h as f64 / PAGE_MIN.1).max(0.5)
}

/// The page, however it is drawn.
enum Page {
    Cef(Arc<Mutex<ChildStdin>>),
    WebView2(WebView2),
}

struct WebView2 {
    window: tao::window::Window,
    webview: wry::WebView,
    size: (i32, i32),
    scale: f64,
    translator: Translator,
    started: Instant,
    frame_event: Arc<crate::nui_surface::Event>,
    /// What the game is told of each picture's section, after the section itself.
    names: [String; 3],
    pictured: Arc<std::sync::atomic::AtomicBool>,
    capture: Option<Capture>,
}

/// The program that draws the page with Chromium. None: a build by hand without it.
fn chromium_program() -> Result<Option<PathBuf>, String> {
    let dir = crate::exe_dir();
    let exe = dir.join(crate::chromium::FOLDER).join("vimp_nui_game.exe");
    if !crate::chromium::ready(&dir)? {
        return Err("Chromium is not complete: open the VI:MP launcher, which downloads it".into());
    }
    Ok(exe.is_file().then_some(exe))
}

/// Starts it. What it asks of the page's files is answered at once from here; the rest goes to the event loop.
fn start_chromium(exe: &std::path::Path, proxy: tao::event_loop::EventLoopProxy<UserEvent>) -> Result<Page, String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(exe)
        .arg("launcher")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else { return Err("no pipes to Chromium".into()) };
    let input = Arc::new(Mutex::new(input));
    let answers = input.clone();
    std::thread::spawn(move || {
        for text in std::io::BufReader::new(output).lines().map_while(Result::ok) {
            let Some(said) = parse(&text) else { continue };
            if let ["request", id, url] = said.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                let (status, headers, body) = page_file(url);
                tell(&answers, "answer", &[id, &status.to_string(), &headers, &nui::base64(&body)]);
            } else if proxy.send_event(UserEvent::Game(Ev::Page(said))).is_err() {
                return;
            }
        }
        let _ = child.wait();
        let _ = proxy.send_event(UserEvent::Game(Ev::PageGone));
    });
    Ok(Page::Cef(input))
}

/// The answer to a request of the page: its status, headers as lines, and bytes.
fn page_file(url: &str) -> (u16, String, Vec<u8>) {
    let Ok(req) = Request::builder().uri(url).body(Vec::new()) else { return (400, String::new(), Vec::new()) };
    let (parts, body) = serve(req).into_parts();
    let headers = parts.headers.iter().filter_map(|(k, v)| Some(format!("{k}: {}\r\n", v.to_str().ok()?))).collect();
    (parts.status.as_u16(), headers, body.into_owned())
}

/// One that is gone is noticed by the thread that reads it.
fn tell(input: &Mutex<ChildStdin>, cmd: &str, fields: &[&str]) {
    let mut input = input.lock().unwrap_or_else(|e| e.into_inner());
    let _ = writeln!(input, "{}", line(cmd, fields)).and_then(|()| input.flush());
}

fn start_webview2(event_loop: &tao::event_loop::EventLoop<UserEvent>, host: &Arc<Host>) -> Result<Page, String> {
    let window = WindowBuilder::new()
        .with_title("VI:MP launcher (in game)")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_focused(false)
        .with_focusable(false)
        .with_skip_taskbar(true)
        .with_undecorated_shadow(false)
        .with_visible(false)
        .with_inner_size(PhysicalSize::new(1280u32, 720u32))
        .with_position(PhysicalPosition::new(nui::off_screen_x(), 0))
        .build(event_loop)
        .map_err(|e| format!("cannot open the page's window: {e}"))?;
    nui::click_through(&window, true);
    nui::set_no_activate(window.hwnd() as isize, true);

    // Not the launcher's own folder: two programs with other browser arguments cannot share one.
    let data = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("ViMP").join("webview-ingame"));
    let mut web = WebContext::new(data);
    let ipc_host = host.clone();
    // Before the page's own scripts: it is in the game (app.js), and its lists are drawn inside it, where the picture has
    // them (nui_widgets.js).
    let script = format!("if (location.origin === 'http://vimp.localhost') window.vimpInGame = true;\n{}", include_str!("nui_widgets.js"));
    let webview = WebViewBuilder::new_with_web_context(&mut web)
        .with_transparent(true)
        .with_visible(false)
        .with_custom_protocol("vimp".into(), |_id, req| serve(req))
        .with_ipc_handler(move |req: Request<String>| ipc_host.on_message(req.body()))
        .with_initialization_script(script)
        // Only its own page: nothing from outside may load where the launcher's commands are.
        .with_navigation_handler(|url| url == PAGE)
        .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Deny)
        .with_devtools(std::env::var_os("VIMP_UI_DEVTOOLS").is_some())
        .with_additional_browser_args(format!("{}{}", nui::BROWSER_ARGS, nui::SURFACE_BROWSER_ARGS))
        .with_url(PAGE)
        .build(&window)
        .map_err(|e| format!("cannot start WebView2 (is the WebView2 runtime installed?): {e}"))?;
    if std::env::var_os("VIMP_UI_DEVTOOLS").is_none() {
        nui::game_like(&webview);
    }
    nui::cdp(&webview, "Emulation.setFocusEmulationEnabled", r#"{"enabled":true}"#);

    let id = std::process::id();
    let names = ["frame", "input", "input-event"].map(|what| format!("Local\\vimp-launcher-{what}-{id}"));
    let frame_event = Arc::new(crate::nui_surface::Event::create(&names[0])?);
    let ring = InputRing::create(&names[1], &names[2])?;
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        let mut batch = Vec::new();
        loop {
            ring.read(100, &mut batch);
            if !batch.is_empty() && proxy.send_event(UserEvent::Game(Ev::Input(std::mem::take(&mut batch)))).is_err() {
                return;
            }
        }
    });
    Ok(Page::WebView2(WebView2 {
        window,
        webview,
        size: (0, 0),
        scale: 0.0,
        translator: Translator::new(unsafe { GetDoubleClickTime() } as u64),
        started: Instant::now(),
        frame_event,
        names,
        pictured: Arc::default(),
        capture: None,
    }))
}

impl Page {
    fn eval(&self, js: &str) {
        match self {
            Page::Cef(input) => tell(input, "eval", &[js]),
            Page::WebView2(p) => { let _ = p.webview.evaluate_script(js); }
        }
    }

    /// A page that is not shown draws nothing, so it costs the game nothing.
    fn show(&self, on: bool) {
        match self {
            Page::Cef(input) => tell(input, "show", &[if on { "1" } else { "0" }]),
            Page::WebView2(p) => {
                let _ = p.webview.set_visible(on);
                unsafe { ShowWindow(p.window.hwnd() as isize, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
            }
        }
    }

    /// The game's window has this size, or still has it.
    fn fit(&mut self, was: Option<((i32, i32), f64)>, size: (i32, i32), scale: f64) -> Result<(), String> {
        match self {
            Page::Cef(input) => {
                if was != Some((size, scale)) {
                    tell(input, "view", &[&size.0.to_string(), &size.1.to_string(), &scale.to_string()]);
                }
                Ok(())
            }
            Page::WebView2(p) => p.fit(size, scale),
        }
    }
}

impl WebView2 {
    fn fit(&mut self, size: (i32, i32), scale: f64) -> Result<(), String> {
        let want = PhysicalSize::new(size.0 as u32, size.1 as u32);
        if size != self.size || self.window.inner_size() != want {
            self.size = size;
            self.window.set_outer_position(PhysicalPosition::new(nui::off_screen_x(), 0));
            self.window.set_inner_size(want);
        }
        if (scale - self.scale).abs() > 0.001 {
            self.scale = scale;
            nui::set_page_scale(&self.webview, scale);
        }
        if self.capture.is_none() {
            let (first, names) = (self.pictured.clone(), self.names.clone());
            let announce = move |a: Announce| {
                first.store(true, std::sync::atomic::Ordering::Release);
                say("surface", &[&a.section, &a.width.to_string(), &a.height.to_string(), &names[0], &names[1], &names[2]]);
            };
            let log = |m: String| say("log", &[&m]);
            let prefix = format!("Local\\vimp-launcher-surface-{}", std::process::id());
            let hwnd = self.window.hwnd() as isize;
            self.capture = Some(Capture::start(hwnd, prefix, self.frame_event.clone(), MIN_PICTURE_INTERVAL_100NS, announce, log)?);
        }
        Ok(())
    }
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let pid: u32 = arg("--pid").and_then(|p| p.parse().ok()).ok_or("ingame: --pid is needed")?;
    let mut game: isize = arg("--hwnd").and_then(|h| h.parse::<u64>().ok()).unwrap_or(0) as isize;
    let server = arg("--server").unwrap_or_default();
    // Meant for the resources' pages: a debugging port set there must not open this page too.
    std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let host = Host::in_game(event_loop.create_proxy(), server);
    let made = chromium_program().and_then(|exe| match exe {
        Some(exe) => start_chromium(&exe, event_loop.create_proxy()),
        None => start_webview2(&event_loop, &host),
    });
    let mut page = match made {
        Ok(page) => page,
        Err(why) => {
            say("fail", &[&why]); // vimp.log says it, and the game opens its own menu
            return Err(why);
        }
    };

    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        for text in std::io::stdin().lock().lines() {
            let Ok(text) = text else { break };
            if let Some(said) = parse(&text) {
                if proxy.send_event(UserEvent::Game(Ev::Said(said))).is_err() {
                    return;
                }
            }
        }
        let _ = proxy.send_event(UserEvent::Game(Ev::Quit));
    });
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(33));
        if proxy.send_event(UserEvent::Game(Ev::Tick)).is_err() {
            return;
        }
    });
    say("hello", &[]);

    let mut looked_at: Option<Instant> = None;
    let mut open = false;
    // What the page was last told of the game's window, and since when a picture of it is awaited.
    let mut fitted: Option<((i32, i32), f64)> = None;
    let mut since: Option<Instant> = None;
    let mut pictured = false;

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let Event::UserEvent(event) = event else { return };
        let mut fail = |why: String| {
            say("fail", &[&why]);
            *flow = ControlFlow::Exit;
        };
        match event {
            UserEvent::Eval(js) => page.eval(&js),
            // The launcher's window is moved, made larger or closed: there is none here (window.rs `game_rule`).
            UserEvent::Win(_) => {}
            UserEvent::Game(Ev::Quit) => *flow = ControlFlow::Exit,
            UserEvent::Game(Ev::Input(events)) => {
                if let Page::WebView2(p) = &mut page {
                    for c in p.translator.translate(&events, p.scale, p.started.elapsed().as_millis() as u64) {
                        nui::cdp(&p.webview, c.method, &c.params);
                    }
                }
            }
            UserEvent::Game(Ev::Page(said)) => match (said[0].as_str(), &said[1..]) {
                ("surface", fields) => {
                    pictured = true;
                    say("surface", &fields.iter().map(String::as_str).collect::<Vec<_>>());
                }
                ("message", [text]) => host.on_message(text),
                ("log", [text]) => say("log", &[text]),
                _ => {}
            },
            UserEvent::Game(Ev::PageGone) if !pictured => fail("Chromium ended before it drew the page".into()),
            // It worked: this ends too, and the game starts another the next time (client/launcherpage.cpp).
            UserEvent::Game(Ev::PageGone) => *flow = ControlFlow::ExitWithCode(1),
            UserEvent::Game(Ev::Said(said)) => match said[0].as_str() {
                cmd @ ("open" | "close") => {
                    open = cmd == "open";
                    page.show(open);
                    host.game_open(open);
                }
                "join_failed" => host.join_failed(said.get(1).map(String::as_str).unwrap_or("The game could not restart.")),
                _ => {}
            },
            UserEvent::Game(Ev::Tick) => {
                if unsafe { IsWindow(game) } == 0 || looked_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                    looked_at = Some(Instant::now());
                    let found = nui::find_game_window(pid);
                    if found != 0 {
                        game = found;
                    }
                }
                if !open {
                    since = None;
                    return;
                }
                let mut r = Rect::default();
                unsafe { GetClientRect(game, &mut r) };
                let size = (r.right - r.left, r.bottom - r.top);
                if size.0 <= 0 || size.1 <= 0 {
                    return; // minimized
                }
                let scale = page_scale(nui::game_monitor_scale(game), size.0, size.1);
                if let Err(e) = page.fit(fitted, size, scale) {
                    return fail(e);
                }
                fitted = Some((size, scale));
                if let Page::WebView2(p) = &page {
                    pictured = p.pictured.load(std::sync::atomic::Ordering::Acquire);
                }
                if !pictured && since.get_or_insert_with(Instant::now).elapsed() >= FIRST_PICTURE_WAIT {
                    fail(format!("no picture of the page in {} s", FIRST_PICTURE_WAIT.as_secs()));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_fits_the_game() {
        assert_eq!(page_scale(1.0, 1920, 1080), 1.0);
        assert_eq!(page_scale(1.5, 3840, 2160), 1.5);
        // 150 % on a 1280x720 game: 853x480 would cut the page.
        assert!((page_scale(1.5, 1280, 720) - 1.125).abs() < 0.001);
        assert_eq!(page_scale(1.0, 100, 100), 0.5);
    }
}
