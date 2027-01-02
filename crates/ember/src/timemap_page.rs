// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The page `ember map --web` opens: a box for each file, as big as your time in
//! it, and the same as a list with the commits. File names and commit subjects
//! are text, whatever they hold. No code is on it.

use crate::cli::duration;
use crate::explain_page::{esc, frame};
use crate::timemap::{File, Map, GUESS};

const CSS: &str = include_str!("timemap_page.css");
const JS: &str = include_str!("timemap_page.js");

fn percent(part: i64, whole: i64) -> i64 {
    (part * 100 / whole.max(1)).clamp(0, 100)
}

fn left(f: &File) -> String {
    if f.exists {
        format!("{}% still there", percent(f.kept, f.secs))
    } else {
        "deleted".into()
    }
}

fn time(secs: i64) -> String {
    esc(&duration(secs))
}

fn file(i: usize, f: &File, most: i64, day: &dyn Fn(i64) -> String) -> String {
    let kept = percent(f.kept, f.secs);
    let mut out = format!(
        "<details class=file id=f{i} data-secs={} data-kept={kept}><summary><span class=name>{}</span>\
         <span class=bar aria-hidden=true><i style='width:{}%;--kept:{kept}%'></i></span>\
         <span class=time>{}</span><span class=left>{}</span></summary><table>",
        f.secs,
        esc(&f.name),
        percent(f.secs, most).max(1),
        time(f.secs),
        left(f),
    );
    for p in &f.parts {
        out.push_str(&format!(
            "<tr><td>{}<small>{}</small><td>{}<td>{}%",
            esc(&p.subject),
            day(p.at),
            time(p.secs),
            percent(p.kept, p.secs)
        ));
    }
    out.push_str("</table></details>");
    out
}

/// `day` is the local date of a time.
pub(crate) fn render(m: &Map, day: &dyn Fn(i64) -> String) -> String {
    let (secs, kept) = m.kept();
    let most = m.files.first().map_or(1, |f| f.secs);
    let mut body = format!(
        "<h1>Where your hours went</h1>\
         <p class=rest>{} &middot; this file is only on your computer</p>\
         <p class=sum><b>{}</b> of your time</p>",
        esc(&m.project),
        time(m.total)
    );
    if secs > 0 {
        body.push_str(&format!(
            "<p class=about>{}{} went into lines that are still there, {} into lines you changed again or deleted.</p>",
            m.looked_up(),
            time(kept),
            time(secs - kept)
        ));
    }
    for n in m.notes.iter().map(String::as_str).chain([GUESS]) {
        body.push_str(&format!("<p class='about rest'>{}</p>", esc(n)));
    }
    body.push_str(
        "<div id=map aria-hidden=true hidden></div>\
         <p class='key map-key' aria-hidden=true><span class=still>still there</span>\
         <span class=again>changed again or deleted</span></p><h3>Files</h3>",
    );
    for (i, f) in m.files.iter().enumerate() {
        body.push_str(&file(i, f, most, day));
    }
    let mut rest = String::new();
    if m.more.0 > 0 {
        let s = if m.more.0 == 1 { "" } else { "s" };
        rest.push_str(&format!(
            "<tr><td>{} more file{s}<td>{}",
            m.more.0,
            time(m.more.1)
        ));
    }
    if m.loose > 0 {
        rest.push_str(&format!("<tr><td>Not in a commit<td>{}", time(m.loose)));
    }
    if !rest.is_empty() {
        body.push_str(&format!("<table class=rows>{rest}</table>"));
    }
    frame("Where your hours went,", CSS, &body, JS)
}
