// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What of an editor plugin's heartbeats the Ember server may get: nothing from
//! while Ember is paused, and nothing from an excluded folder. The place a plugin
//! sent to before Ember is not Ember's business, so it always gets everything.
//!
//! When it can't be told, the answer is no, as for Kindle: a heartbeat holds the
//! path of a file.

use std::path::{Path, PathBuf};

use serde_json::{value::RawValue, Value};

use crate::control::{self, Control};
use crate::{hooks, remote};

pub(crate) struct Rules {
    control: Control,
    pauses: remote::Pauses,
}

impl Rules {
    /// An error when `control.json` or the list of pauses can't be read.
    pub fn load(dir: &Path) -> Result<Rules, String> {
        Ok(Rules {
            control: control::load(dir)?,
            pauses: remote::Pauses::load(dir)?,
        })
    }

    pub fn paused(&self) -> bool {
        self.control.paused
    }

    /// The heartbeats of `body` that may go to Ember, each as it was sent. None
    /// when there are none. A heartbeat's own time decides about a pause, so one
    /// that wakatime-cli kept and sends after `ember resume` is still left out.
    pub fn allowed(&self, body: &[u8]) -> Option<Vec<u8>> {
        let Ok(items) = serde_json::from_slice::<Vec<&RawValue>>(body) else {
            let one = serde_json::from_slice(body).ok()?;
            return self.allows(&one).then(|| body.to_vec());
        };
        let kept: Vec<&str> = items
            .iter()
            .map(|i| i.get())
            .filter(|i| serde_json::from_str(i).is_ok_and(|v| self.allows(&v)))
            .collect();
        if kept.len() == items.len() {
            return Some(body.to_vec());
        }
        (!kept.is_empty()).then(|| format!("[{}]", kept.join(",")).into_bytes())
    }

    fn allows(&self, beat: &Value) -> bool {
        // The server refuses one without a time anyway.
        let time = match &beat["time"] {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        };
        let Some(time) = time.filter(|t| t.is_finite()) else {
            return false;
        };
        !self.pauses.covers(time.floor() as i64) && !self.excluded(beat)
    }

    fn excluded(&self, beat: &Value) -> bool {
        let list = &self.control.excluded;
        if list.is_empty() {
            return false;
        }
        let project = beat["project"].as_str().unwrap_or_default().trim();
        // The first is a plugin's word for "the same as before".
        if project == "<<LAST_PROJECT>>" || list.iter().any(|x| x.project == project) {
            return true;
        }
        let entity = beat["entity"].as_str().unwrap_or_default();
        // An app or a web address, or a file on another computer.
        let is_file = matches!(beat["type"].as_str(), None | Some("file"));
        if !is_file || entity.contains("://") {
            return false;
        }
        let path = Path::new(entity);
        if !path.is_absolute() {
            // `hide_file_names` in the WakaTime settings: no telling where it is.
            return true;
        }
        let real = real_path(path);
        let repo = real.parent().and_then(hooks::git_project_name);
        list.iter().any(|x| {
            path.starts_with(&x.path)
                || real.starts_with(&x.path)
                || repo.as_deref() == Some(x.project.as_str())
        })
    }
}

/// With links resolved, as excluded folders are kept. For a file that is gone, the
/// nearest folder that is still there counts.
fn real_path(path: &Path) -> PathBuf {
    for a in path.ancestors() {
        if let Ok(real) = a.canonicalize() {
            return match path.strip_prefix(a) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    path.to_path_buf()
}
