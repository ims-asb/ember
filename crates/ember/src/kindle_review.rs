// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The page `ember kindle review` writes: a single local HTML file that plays a
//! session back and shows what `verify` found, so someone can look it over
//! without installing anything. It reads the pictures from the session folder
//! and sends nothing anywhere.

use ember_core::lapse::{cam_file, frame_file, Frame, Report};

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn duration(secs: i64) -> String {
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// The page. `name` is the session name; pictures are read as `frames/...` and
/// `camera/...` next to the page.
pub fn render(name: &str, frames: &[Frame], r: &Report, every: i64) -> String {
    // Only numbers and file names go into the data, so it can't close the script.
    let data: Vec<serde_json::Value> = frames
        .iter()
        .map(|f| {
            serde_json::json!({
                "t": f.t,
                // Built from the number, never from the log's own file name,
                // so a log from someone else can't make this page load a
                // web address.
                "f": frame_file(f.i),
                "c": f.cam_sha.as_ref().map(|_| cam_file(f.i)),
            })
        })
        .collect();
    let data = serde_json::to_string(&data)
        .unwrap_or_else(|_| "[]".into())
        .replace('<', "\\u003c");
    let verdict = if r.ok() {
        (
            "ok",
            "Checked: every picture matches the log and the chain is intact",
        )
    } else if r.problems.is_empty() {
        (
            "warn",
            "Chain intact, but the screen looks frozen or looped",
        )
    } else {
        (
            "bad",
            "Did not pass: pictures or log lines were changed or removed",
        )
    };
    let problems: String = r
        .problems
        .iter()
        .map(|p| format!("<li>{}</li>", esc(p)))
        .collect();
    format!(
        r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Kindle: {name}</title>
<style>
:root{{--bg:#fff7ee;--ink:#2a1a12;--mut:#7a6355;--card:#fff;--line:#ecd9c6;--fire:#e8541e;--ok:#2f7d4f;--warn:#b7791f;--bad:#c0392b}}
@media(prefers-color-scheme:dark){{:root{{--bg:#1c1410;--ink:#f6e9dc;--mut:#b49b88;--card:#271b15;--line:#43302a}}}}
*{{box-sizing:border-box}}body{{margin:0;background:var(--bg);color:var(--ink);font:16px/1.5 system-ui,sans-serif}}
main{{max-width:980px;margin:0 auto;padding:24px 16px 48px}}
h1{{font-size:1.5rem;margin:0 0 4px}}.sub{{color:var(--mut);margin:0 0 16px}}
.verdict{{padding:10px 14px;border-radius:10px;border:2px solid var(--line);font-weight:600}}
.ok{{border-color:var(--ok)}}.warn{{border-color:var(--warn)}}.bad{{border-color:var(--bad)}}
.stats{{display:grid;grid-template-columns:repeat(auto-fit,minmax(130px,1fr));gap:10px;margin:16px 0}}
.stat{{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:10px 12px}}
.stat b{{display:block;font-size:1.25rem}}.stat span{{color:var(--mut);font-size:.85rem}}
.view{{position:relative;background:#000;border-radius:10px;overflow:hidden}}
.view img.main{{display:block;width:100%;height:auto}}
.view img.cam{{position:absolute;right:10px;bottom:10px;width:24%;border:2px solid var(--fire);border-radius:8px;background:#000}}
.bar{{display:flex;gap:10px;align-items:center;margin:12px 0}}
button{{font:inherit;padding:6px 14px;border-radius:8px;border:1px solid var(--fire);background:var(--fire);color:#fff;cursor:pointer}}
input[type=range]{{flex:1}}select{{font:inherit;padding:5px;border-radius:8px}}
#tl{{display:flex;height:14px;border-radius:7px;overflow:hidden;background:var(--line)}}
#tl i{{display:block;height:100%}}#tl .on{{background:var(--fire)}}#tl .gap{{background:var(--line)}}
#when{{color:var(--mut);font-variant-numeric:tabular-nums}}
code{{word-break:break-all;font-size:.8rem}}.note{{color:var(--mut);font-size:.85rem;margin-top:20px}}
</style></head><body><main>
<h1>Kindle timelapse: {name}</h1>
<p class="sub">One picture about every {every} seconds. Everything on this page stays on this computer.</p>
<div class="verdict {vc}">{vt}</div>
<ul>{problems}</ul>
<div class="stats">
<div class="stat"><b>{frames}</b><span>pictures</span></div>
<div class="stat"><b>{active}</b><span>active time</span></div>
<div class="stat"><b>{span}</b><span>start to end</span></div>
<div class="stat"><b>{pauses}</b><span>pauses</span></div>
<div class="stat"><b>{repeated}</b><span>repeated pictures</span></div>
<div class="stat"><b>{cams}</b><span>camera pictures</span></div>
</div>
<div class="view"><img class="main" id="img" alt="screen"><img class="cam" id="cam" alt="camera" hidden></div>
<div class="bar"><button id="play">Play</button><input type="range" id="seek" min="0" value="0">
<select id="speed"><option value="400">Slow</option><option value="150" selected>Normal</option><option value="50">Fast</option></select></div>
<div id="when"></div><div id="tl" title="Orange is recorded time; grey is a pause"></div>
<p class="note">Head hash: <code>{head}</code><br>
This check was made on the computer that recorded it. It catches edits and removed pictures, but it does not prove who sat at the screen, so a reviewer should still look at the work itself.</p>
</main>
<script>
const F={data},every={every};
const img=document.getElementById('img'),cam=document.getElementById('cam'),seek=document.getElementById('seek'),when=document.getElementById('when'),play=document.getElementById('play');
seek.max=Math.max(0,F.length-1);let i=0,timer=null;
function show(n){{i=n;seek.value=n;img.src=F[n].f;if(F[n].c){{cam.src=F[n].c;cam.hidden=false}}else cam.hidden=true;
when.textContent='Picture '+(n+1)+' of '+F.length+' - '+new Date(F[n].t*1000).toLocaleString()}}
function tick(){{if(i>=F.length-1){{stop();return}}show(i+1)}}
function stop(){{clearInterval(timer);timer=null;play.textContent='Play'}}
function start(){{if(i>=F.length-1)show(0);timer=setInterval(tick,+document.getElementById('speed').value);play.textContent='Pause'}}
play.onclick=()=>timer?stop():start();
document.getElementById('speed').onchange=()=>{{if(timer){{stop();start()}}}};
seek.oninput=()=>{{stop();show(+seek.value)}};
const tl=document.getElementById('tl');
for(let k=1;k<F.length;k++){{const g=F[k].t-F[k-1].t,w=Math.max(g,1),e=document.createElement('i');
e.className=g>every*3?'gap':'on';e.style.flex=(g>every*3?every:w)+' 0 0';tl.appendChild(e)}}
if(F.length)show(0);
</script></body></html>
"##,
        name = esc(name),
        every = every,
        vc = verdict.0,
        vt = verdict.1,
        problems = problems,
        frames = r.frames,
        active = duration(r.active_secs),
        span = duration(r.span_secs),
        pauses = r.pauses,
        repeated = r.repeated,
        cams = r.camera_frames,
        head = esc(&r.head),
        data = data,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::lapse::{check, next_frame, next_frame_cam, sha256_hex};

    fn session(n: u64, cam: bool) -> (Vec<Frame>, Report) {
        let mut v: Vec<Frame> = Vec::new();
        for k in 0..n {
            let sha = sha256_hex(format!("p{k}").as_bytes());
            let f = if cam {
                next_frame_cam(
                    v.last(),
                    100 + k as i64 * 10,
                    &format!("frames/{k:06}.png"),
                    &sha,
                    Some("c"),
                )
            } else {
                next_frame(
                    v.last(),
                    100 + k as i64 * 10,
                    &format!("frames/{k:06}.png"),
                    &sha,
                )
            };
            v.push(f);
        }
        let r = check(&v, 10, |_| None);
        (v, r)
    }

    #[test]
    fn the_page_shows_the_numbers_and_the_pictures() {
        let (f, r) = session(3, true);
        let html = render("my <build>", &f, &r, 10);
        assert!(html.contains("Kindle timelapse: my &lt;build&gt;"));
        assert!(html.contains("frames/000002.png") && html.contains("camera/000001.png"));
        assert!(html.contains(&r.head));
        assert!(!html.contains("my <build>"));
    }

    #[test]
    fn the_page_never_uses_file_names_from_the_log() {
        let sha = sha256_hex(b"x");
        let f = next_frame(None, 100, "https://tracker.example/pixel.gif", &sha);
        let r = check(std::slice::from_ref(&f), 10, |_| Some(sha.clone()));
        let html = render("t", &[f], &r, 10);
        assert!(!html.contains("tracker.example"));
        assert!(html.contains("frames/000000.png"));
        assert!(html.contains("unexpected file name"));
    }

    #[test]
    fn a_failed_check_is_not_shown_as_ok() {
        let (f, r) = session(3, false);
        // Files are missing here, so the check fails.
        assert!(!r.problems.is_empty());
        let html = render("t", &f, &r, 10);
        assert!(html.contains("verdict bad") && html.contains("file missing"));
    }
}
