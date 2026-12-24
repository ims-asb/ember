// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! One small file per AI session, so a hook can know what an earlier hook of
//! the same session saw. Never any prompt text. Files not used for a week are
//! deleted.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use crate::{handedits::short_hash, store};

/// Notes about sessions not used for this long are deleted.
const KEEP: Duration = Duration::from_secs(7 * 86_400);

/// Where the notes of session `id` are kept, in `folder` of the data folder.
pub(crate) fn file(dir: &Path, folder: &str, id: &str) -> PathBuf {
    dir.join(folder).join(format!("{}.json", short_hash(&[id])))
}

pub(crate) fn load<T: DeserializeOwned + Default>(file: &Path) -> T {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Losing a note only makes one count less exact, so problems are ignored: the
/// event itself must still be logged.
pub(crate) fn save<T: Serialize>(file: &Path, notes: &T) {
    let Some(folder) = file.parent() else { return };
    if store::create_private_dir(folder).is_ok() {
        let _ = store::write_private(file, &serde_json::to_string(notes).expect("json"));
    }
}

/// How long an agent that asked at `asked` waited for you to allow a tool,
/// from the hook `v` that ran after the tool did. `None` if it didn't wait.
pub(crate) fn permission_wait(asked: i64, v: &Value, now: i64) -> Option<u32> {
    let ran = v.get("duration_ms").and_then(Value::as_i64).unwrap_or(0) / 1000;
    waiting(now.saturating_sub(asked).saturating_sub(ran.max(0)))
}

/// `secs` as the wait that goes on an event. `None` if there was none.
pub(crate) fn waiting(secs: i64) -> Option<u32> {
    (secs > 0).then(|| u32::try_from(secs).unwrap_or(u32::MAX))
}

pub(crate) fn forget_old(dir: &Path, folder: &str) {
    let Ok(files) = std::fs::read_dir(dir.join(folder)) else {
        return;
    };
    for file in files.flatten() {
        let old = file.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
            SystemTime::now()
                .duration_since(t)
                .is_ok_and(|age| age > KEEP)
        });
        if old {
            let _ = std::fs::remove_file(file.path());
        }
    }
}
