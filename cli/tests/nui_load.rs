//! What resource pages take in a real `vimp nui` with Chromium, by how many there are and how often they are drawn: the
//! numbers of `resmon` (F8). It checks what does not depend on the machine: a process for each resource, nothing drawn
//! while nothing moves, and no more pictures than the pages ask for. The table it prints is for reading:
//!
//!   VIMP_TEST_NUI_EXE=...\nui-cef\vimp_nui_game.exe cargo test --release -p vimp --test nui_load -- --nocapture
//!
//! VIMP_TEST_NUI_ARGS adds Chromium switches, to compare. Without VIMP_TEST_NUI_EXE it does nothing: WebView2 does not
//! say what its pages take.
#![cfg(windows)]

mod nui_helper;
use nui_helper::Helper;

// The kinds of cli/src/nui.rs.
const TO_FILE: u8 = 1;
const TO_PAGE: u8 = 2;
const TO_DROP: u8 = 3;
const TO_MESSAGE: u8 = 4;
const FROM_CALL: u8 = 10;
const FROM_HELLO: u8 = 11;
const TO_RESMON: u8 = 22;
const FROM_RESMON: u8 = 23;

/// A HUD of some 300 elements with one bar that moves while it is told to.
const PAGE: &str = r#"<!DOCTYPE html><html><head><style>
body{margin:0;font:14px sans-serif;color:#fff}.c{position:absolute;right:20px;top:20px;width:320px;background:#000a;border-radius:8px}
.c div{padding:2px 8px}#bar{position:absolute;left:20px;bottom:20px;width:300px;height:12px;background:#3cf;transform-origin:0 0}
</style></head><body><div id="bar"></div><div class="c" id="list"></div><script>
for(let i=0;i<150;i++){const d=document.createElement('div');d.innerHTML='Item <b>'+i+'</b>';list.appendChild(d)}
let on=false;const step=t=>{bar.style.transform='scaleX('+(.5+Math.sin(t/300)/2)+')';if(on)requestAnimationFrame(step)};
addEventListener('message',e=>{on=e.data.move;if(on)requestAnimationFrame(step)});
fetch('https://'+GetParentResourceName()+'/up',{method:'POST',body:'{}'});
</script></body></html>"#;

struct Use {
    pictures: f32,
    most: i32,
    rows: Vec<(String, f32, u64)>,
}

impl Use {
    /// The mean of `seconds` answers, after two that still hold what was before.
    fn measure(h: &mut Helper, seconds: usize) -> Use {
        h.send(TO_RESMON, &["0"]);
        h.forget(FROM_RESMON);
        h.send(TO_RESMON, &["1"]);
        for _ in 0..2 {
            h.next(FROM_RESMON);
        }
        let mut all: Option<Use> = None;
        for _ in 0..seconds {
            let f = h.next(FROM_RESMON);
            let one = Use {
                pictures: f[0].parse().unwrap(),
                most: f[1].parse().unwrap(),
                rows: f[2..].chunks(3).map(|r| (r[0].clone(), r[1].parse().unwrap(), r[2].parse().unwrap())).collect(),
            };
            match &mut all {
                None => all = Some(one),
                Some(sum) => {
                    sum.pictures += one.pictures;
                    sum.most = one.most;
                    for (name, cpu, kb) in one.rows {
                        match sum.rows.iter_mut().find(|r| r.0 == name) {
                            Some(r) => (r.1, r.2) = (r.1 + cpu, kb),
                            None => sum.rows.push((name, cpu, kb)),
                        }
                    }
                }
            }
        }
        let mut all = all.unwrap();
        all.pictures /= seconds as f32;
        all.rows.iter_mut().for_each(|r| r.1 /= seconds as f32);
        all
    }

    fn of(&self, pages: bool) -> (f32, u64) {
        self.rows.iter().filter(|r| pages == r.0.starts_with("hud")).fold((0.0, 0), |s, r| (s.0 + r.1, s.1 + r.2))
    }

    fn print(&self, pages: usize, what: &str) {
        let ((cpu, kb), (rest_cpu, rest_kb)) = (self.of(true), self.of(false));
        println!("LOAD | {pages} | {what} | {:.0} of {} | {cpu:.1} % | {} MB | {rest_cpu:.1} % | {} MB | {} MB",
            self.pictures, self.most, kb / 1024, rest_kb / 1024, (kb + rest_kb) / 1024);
    }
}

#[test]
fn each_page_has_its_process_and_a_still_one_draws_nothing() {
    if std::env::var_os("VIMP_TEST_NUI_EXE").is_none_or(|v| v.is_empty()) {
        return;
    }
    let extra = std::env::var("VIMP_TEST_NUI_ARGS").unwrap_or_default();
    let extra: Vec<&str> = extra.split_whitespace().collect();
    let mut h = Helper::start("load", &extra);
    h.next(FROM_HELLO);
    println!("LOAD | pages | what they do | pictures/s | pages' processor | pages' memory | the rest's | its memory | in all");
    let mut up = 0;
    for pages in [1, 5, 10] {
        while up < pages {
            up += 1;
            let name = format!("hud{up}");
            h.send(TO_FILE, &[&name, "index.html", PAGE]);
            h.send(TO_PAGE, &[&name, "index.html"]);
            h.next(FROM_CALL);
        }
        let still = Use::measure(&mut h, 3);
        still.print(pages, "still");
        if extra.is_empty() {
            let own = still.rows.iter().filter(|r| r.0.starts_with("hud") && r.2 > 0).count();
            assert_eq!(own, pages, "a process of its own for each resource: {:?}", still.rows);
        }
        assert!(still.pictures < 1.0, "pictures of pages that do not move: {}", still.pictures);

        for i in 1..=pages {
            h.send(TO_MESSAGE, &[&format!("hud{i}"), r#"{"move":true}"#]);
        }
        let moving = Use::measure(&mut h, 3);
        moving.print(pages, "all move");
        assert!(moving.most == 60 && moving.pictures > 1.0 && moving.pictures < 66.0, "{} of {}", moving.pictures, moving.most);
        for i in 1..=pages {
            h.send(TO_MESSAGE, &[&format!("hud{i}"), r#"{"move":false}"#]);
        }
    }
    // One page alone at its own pace (`ui_page_fps`).
    for i in 1..=up {
        h.send(TO_DROP, &[&format!("hud{i}")]);
    }
    for fps in [120, 60, 30] {
        let name = format!("hud-{fps}");
        h.send(TO_FILE, &[&name, "index.html", PAGE]);
        h.send(TO_PAGE, &[&name, "index.html", &fps.to_string()]);
        h.next(FROM_CALL);
        h.send(TO_MESSAGE, &[&name, r#"{"move":true}"#]);
        let one = Use::measure(&mut h, 3);
        one.print(1, &format!("moves, ui_page_fps {fps}"));
        assert!(one.most == fps && one.pictures > 1.0 && one.pictures < fps as f32 * 1.1, "{} of {}", one.pictures, one.most);
        h.send(TO_DROP, &[&name]);
    }
}
