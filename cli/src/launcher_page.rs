//! `nui-cef\vimp_nui_game.exe launcher`: draws the launcher's page in the game with Chromium (CEF), as the servers' pages
//! are drawn, in a process and a browser profile of its own. `vimp ingame` (ingame.rs) starts it and does everything
//! else: it answers the page's requests and commands, follows the game's window and talks with the game. Here there is
//! only a browser, which shows that page and no other (experiments/nui-cef/cef_host.cpp, VIMP_CEF_LAUNCHER).
//!
//! They talk over its standard input and output, in the lines of pipe_line.rs:
//!   ingame -> here: view w h scale (device pixels) | show 0/1 | eval js | answer id status headers base64
//!   here -> ingame: surface section w h frame_event input_section input_event | message text | request id url | log text

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::Instant;

use crate::nui::{cef, cef_input::CefInput, cef_pictures, PictureSays};
use crate::nui_surface::{Announce, Event, InputEvent, InputRing};
use crate::pipe_line::{from_base64, line, parse};

#[link(name = "user32")]
extern "system" {
    fn GetDoubleClickTime() -> u32;
}

enum Said {
    Line(Vec<String>),
    /// `vimp ingame` is gone.
    End,
    Input(Vec<InputEvent>),
    Message(String),
    Request(String, cef::Later),
    Surface(Announce),
    State(i32),
    NoPicture,
    Log(String),
}

fn say(cmd: &str, fields: &[&str]) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", line(cmd, fields)).and_then(|()| out.flush());
}

fn response(status: u16, reason: &str) -> cef::Response {
    cef::Response { status, reason: reason.into(), headers: Vec::new(), body: cef::Body::Empty }
}

/// `answer`'s fields after the number.
fn answered(said: &[String]) -> Option<cef::Response> {
    let [status, headers, body] = said else { return None };
    let headers = headers.lines().filter_map(|l| l.split_once(": ")).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut out = response(status.parse().ok()?, "Launcher");
    out.headers = headers;
    out.body = cef::Body::Owned(from_base64(body)?);
    Some(out)
}

/// A size in device pixels and its scale as CEF takes them.
fn view(said: &[String]) -> Option<(i32, i32, f64)> {
    let [w, h, scale] = said else { return None };
    let (w, h, scale): (f64, f64, f64) = (w.parse().ok()?, h.parse().ok()?, scale.parse().ok()?);
    let dip = |pixels: f64| ((pixels / scale).round() as i32).max(1);
    (0.5..=4.0).contains(&scale).then(|| (dip(w), dip(h), scale))
}

fn browser(api: cef::Api, script: String, tx: &Sender<Said>, frame_event: Arc<Event>) -> Result<cef::Host, &'static str> {
    let tell = || tx.clone();
    let (section, no_picture, log) = (tell(), tell(), tell());
    let pictures = cef_pictures(true, format!("Local\\vimp-launcher-surface-{}", std::process::id()), frame_event, PictureSays {
        section: Box::new(move |a| { let _ = section.send(Said::Surface(a)); }),
        drawn: Box::new(|| {}),
        failed: Box::new(move || { let _ = no_picture.send(Said::NoPicture); }),
        log: Box::new(move |text| { let _ = log.send(Said::Log(text.to_string())); }),
    });
    let (request, message, state) = (tell(), tell(), tell());
    cef::Host::create(api, cef::Options {
        kind: cef::Kind::Launcher(script),
        parent_hwnd: 0, width_dip: 1280, height_dip: 720, scale: 1.0, frame_rate: 120,
        allow_devtools: std::env::var_os("VIMP_UI_DEVTOOLS").is_some(),
        shared_texture: pictures.accelerated.is_some(),
    }, cef::Callbacks {
        accelerated: pictures.accelerated,
        paint: pictures.paint,
        request: Box::new(move |asked, later| {
            if asked.method != "GET" {
                return Some(response(405, "Method Not Allowed"));
            }
            if let Some(later) = later.take() {
                let _ = request.send(Said::Request(asked.url.to_string(), later));
            }
            None
        }),
        media: None, // refused
        navigate: None,
        message: Box::new(move |text| { let _ = message.send(Said::Message(text.to_string())); }),
        state: Box::new(move |code| { let _ = state.send(Said::State(code)); }),
        log: Box::new(|_, _| {}),
        stats: Box::new(|_| {}),
    })
}

pub(crate) fn run(api: cef::Api) -> Result<(), String> {
    let (tx, rx) = channel();
    let lines = tx.clone();
    std::thread::spawn(move || {
        for text in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(said) = parse(&text) {
                if lines.send(Said::Line(said)).is_err() {
                    return;
                }
            }
        }
        let _ = lines.send(Said::End);
    });

    let id = std::process::id();
    let frame_name = format!("Local\\vimp-launcher-frame-{id}");
    let input_name = format!("Local\\vimp-launcher-input-{id}");
    let input_event = format!("Local\\vimp-launcher-input-event-{id}");
    let frame_event = Arc::new(Event::create(&frame_name)?);
    let ring = InputRing::create(&input_name, &input_event)?;
    let input = tx.clone();
    std::thread::spawn(move || {
        let mut batch = Vec::new();
        loop {
            ring.read(100, &mut batch);
            if !batch.is_empty() && input.send(Said::Input(std::mem::take(&mut batch))).is_err() {
                return;
            }
        }
    });

    // Before the page's own scripts: it is in the game (app.js), and its lists are drawn inside it (nui_widgets.js).
    let script = format!("window.vimpInGame = true;\n{}", include_str!("nui_widgets.js"));
    let host = browser(api, script, &tx, frame_event)?;
    host.hidden(true);

    let started = Instant::now();
    let double_click_ms = u64::from(unsafe { GetDoubleClickTime() });
    let mut translator = CefInput::default();
    let mut scale = 1.0;
    let mut waiting: HashMap<u32, cef::Later> = HashMap::new();
    let mut asked = 0u32;
    // Scripts for a page that is still loading.
    let (mut loaded, mut queued) = (false, Vec::new());
    let mut inspect = std::env::var_os("VIMP_UI_DEVTOOLS").is_some();
    // A page that is over says why, and this ends: `vimp ingame` ends with it, and the game starts both again when the
    // launcher is opened the next time.
    let over = |why: &str| {
        say("log", &[why]);
        Err(why.to_string())
    };
    for said in rx {
        match said {
            Said::End => return Ok(()),
            Said::Line(said) => match (said[0].as_str(), &said[1..]) {
                ("view", rest) => {
                    if let Some((w, h, s)) = view(rest) {
                        scale = s;
                        if !host.resize(w, h, s as f32) {
                            say("log", &[&format!("Chromium cannot draw {w}x{h} at a scale of {s}")]);
                        }
                    }
                }
                ("show", [on]) => {
                    host.hidden(on != "1");
                    host.focus(on == "1");
                    if on == "1" && std::mem::take(&mut inspect) {
                        host.devtools();
                    }
                }
                ("eval", [js]) if loaded => { host.eval(js); }
                ("eval", [js]) => queued.push(js.clone()),
                ("answer", [id, rest @ ..]) => {
                    if let Some(later) = id.parse().ok().and_then(|id| waiting.remove(&id)) {
                        later.send(answered(rest).unwrap_or_else(|| response(500, "Internal Server Error")));
                    }
                }
                _ => {}
            },
            Said::Input(events) => {
                let now = started.elapsed().as_millis() as u64;
                for event in events {
                    if let Some(input) = translator.translate(event, scale, now, double_click_ms) {
                        host.input(&input);
                    }
                }
            }
            Said::Message(text) => say("message", &[&text]),
            Said::Request(url, later) => {
                asked = asked.wrapping_add(1);
                waiting.insert(asked, later);
                say("request", &[&asked.to_string(), &url]);
            }
            Said::Surface(a) => {
                say("surface", &[&a.section, &a.width.to_string(), &a.height.to_string(), &frame_name, &input_name, &input_event]);
            }
            Said::State(2) => {
                loaded = true;
                for js in queued.drain(..) {
                    host.eval(&js);
                }
            }
            Said::State(-1) => return over("Chromium did not load the page"),
            Said::State(-2) => return over("Chromium's page process ended"),
            Said::State(_) => {}
            Said::NoPicture => return over("Chromium's pictures cannot be shared"),
            Said::Log(text) => say("log", &[&text]),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(all: &[&str]) -> Vec<String> {
        all.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_view_is_in_the_pages_own_pixels() {
        assert_eq!(view(&fields(&["2560", "1440", "1.25"])), Some((2048, 1152, 1.25)));
        assert_eq!(view(&fields(&["2560", "1440", "NaN"])), None);
        assert_eq!(view(&fields(&["2560", "1440"])), None);
    }

    #[test]
    fn an_answer_is_whole_or_none() {
        let a = answered(&fields(&["200", "Content-Type: text/html\r\nCache-Control: no-store\r\n", "aGk="])).unwrap();
        assert_eq!((a.status, a.headers.len()), (200, 2));
        assert_eq!(a.headers[0], ("Content-Type".to_string(), "text/html".to_string()));
        assert!(matches!(a.body, cef::Body::Owned(b) if b == b"hi"));
        assert!(answered(&fields(&["200", "", "a?"])).is_none());
        assert!(answered(&fields(&["200", ""])).is_none());
    }
}
