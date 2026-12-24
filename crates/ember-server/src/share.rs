// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What makes a profile or project page easy to pass on: the tags that turn a
//! link into a picture in Slack and Discord, and the Share section (the card,
//! the link, the image and a README badge).
//!
//! Nothing here reads the database. Every fact is one the page already shows.

use crate::api::{escape, hours};
use crate::graphics::TAGLINE;

/// A page that can be shared. The paths start with `/` and are already
/// percent-encoded; `title` and `description` are plain text.
pub struct Shared {
    pub title: String,
    pub description: String,
    pub page: String,
    pub image: String,
    pub badge: String,
    /// The name the picture is saved under.
    pub file: String,
}

/// The facts for a link preview, most convincing first. Only verified time is
/// given in hours.
pub fn describe(verified_secs: i64, streak: i64, days: i64) -> String {
    let mut parts = Vec::new();
    if verified_secs >= 60 {
        parts.push(format!("{} verified", hours(verified_secs)));
    }
    if streak >= 2 {
        parts.push(format!("{streak}-day streak"));
    }
    if days > 0 {
        parts.push(format!(
            "{days} {} building",
            if days == 1 { "day" } else { "days" }
        ));
    }
    if parts.is_empty() {
        TAGLINE.to_string()
    } else {
        parts.join(", ")
    }
}

/// The tags that make a link to the page preview as its card. `base` is the
/// server's public address (empty: relative links).
pub fn og_tags(base: &str, s: &Shared) -> String {
    // Link previews don't draw SVG, so `image` is always a PNG.
    format!(
        "<meta property='og:type' content='profile'>\
         <meta property='og:site_name' content='Ember'>\
         <meta property='og:title' content='{title}'>\
         <meta property='og:description' content='{text}'>\
         <meta name=description content='{text}'>\
         <meta property='og:url' content='{page}'>\
         <meta property='og:image' content='{image}'>\
         <meta property='og:image:type' content='image/png'>\
         <meta property='og:image:width' content='1200'>\
         <meta property='og:image:height' content='630'>\
         <meta property='og:image:alt' content='{title}: {text}'>\
         <meta name='twitter:card' content='summary_large_image'>",
        title = escape(&s.title),
        text = escape(&s.description),
        page = escape(&format!("{base}{}", s.page)),
        image = escape(&format!("{base}{}", s.image)),
    )
}

/// The Share section. It opens without scripts; the buttons that need one stay
/// hidden until [`SCRIPT`] runs. The picture is only fetched once it is open.
pub fn panel(base: &str, s: &Shared) -> String {
    // `{o}` is the server's address, filled in by the script when the server
    // wasn't told its own. Paths are percent-encoded, so they never hold it.
    let badge = format!("[![ember]({{o}}{})]({{o}}{})", s.badge, s.page);
    format!(
        "<style>{CSS}</style><details class=share data-page='{page}' data-title='{title}'>\
         <summary>Share</summary>\
         <img src='{image}' width=1200 height=630 loading=lazy alt='{title}: {text}'>\
         <p class=acts><button type=button data-do=copy hidden>Copy link</button>\
         <button type=button data-do=send class=plain hidden>Send to...</button>\
         <a class='btn plain' href='{image}' download='{file}'>Save image</a></p>\
         <label for=readme>README badge</label>\
         <div class=md><input id=readme readonly value='{value}' data-md='{badge}'>\
         <button type=button data-do=badge class=plain hidden>Copy</button></div>\
         <p class=muted role=status></p></details>",
        page = escape(&s.page),
        title = escape(&s.title),
        text = escape(&s.description),
        image = escape(&s.image),
        file = escape(&s.file),
        value = escape(&badge.replace("{o}", base)),
        badge = escape(&badge),
    )
}

const CSS: &str = "\
    .share{margin:1.2rem 0}\
    .share summary,.share .plain{display:inline-block;font:700 16px var(--sans);background:none;color:var(--fg);\
    border:2px solid var(--fg);border-radius:6px;padding:8px 16px;cursor:pointer;text-decoration:none}\
    .share summary{list-style:none}.share summary::-webkit-details-marker{display:none}\
    .share summary:hover,.share .plain:hover{background:var(--track)}\
    .share img{display:block;width:100%;height:auto;margin:1rem 0;border:1px solid var(--line);border-radius:6px}\
    .acts{display:flex;flex-wrap:wrap;gap:10px}.md{display:flex;gap:10px}\
    .md input{flex:1;min-width:0;font-size:16px}.share [hidden]{display:none}";

pub const SCRIPT: &str = "(function(){var s=document.querySelector('.share');if(!s)return;\
var o=location.origin,url=o+s.dataset.page,md=s.querySelector('[data-md]'),say=s.querySelector('[role=status]');\
md.value=md.dataset.md.split('{o}').join(o);\
function byHand(t){md.value=t;md.focus();md.select();say.textContent='Copy the selected text.'}\
function copy(t,what){if(!navigator.clipboard)return byHand(t);\
navigator.clipboard.writeText(t).then(function(){say.textContent=what+' copied.'},function(){byHand(t)})}\
var act={copy:function(){copy(url,'Link')},badge:function(){copy(md.dataset.md.split('{o}').join(o),'Badge')},\
send:function(){navigator.share({title:s.dataset.title,url:url}).catch(function(){})}};\
s.querySelectorAll('[data-do]').forEach(function(b){var d=b.dataset.do;if(d==='send'&&!navigator.share)return;\
b.hidden=false;b.addEventListener('click',act[d])})})()";

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> Shared {
        Shared {
            title: "<b>'x' on Ember".into(),
            description: "1h 00m verified".into(),
            page: "/u/luke/%3Cb%3E".into(),
            image: "/u/luke/%3Cb%3E/card.png".into(),
            badge: "/badge/luke/%3Cb%3E.svg".into(),
            file: "ember-luke.png".into(),
        }
    }

    #[test]
    fn hours_are_only_given_when_verified() {
        assert_eq!(
            describe(5_400, 11, 62),
            "1h 30m verified, 11-day streak, 62 days building"
        );
        assert_eq!(describe(0, 1, 1), "1 day building");
        assert_eq!(describe(0, 0, 0), TAGLINE);
    }

    #[test]
    fn names_are_escaped_and_links_are_absolute() {
        let tags = og_tags("https://e.example", &shared());
        assert!(tags.contains("content='https://e.example/u/luke/%3Cb%3E/card.png'"));
        let html = panel("https://e.example", &shared());
        assert!(html.contains(
            "value='[![ember](https://e.example/badge/luke/%3Cb%3E.svg)](https://e.example/u/luke/%3Cb%3E)'"
        ));
        for out in [tags, html] {
            assert!(!out.contains("<b>") && !out.contains("'x'"), "{out}");
        }
    }
}
