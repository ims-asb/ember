// SPDX-License-Identifier: AGPL-3.0-only
//! Events in (JSON lines, or a ledger), Ember's own count out: the totals and
//! what each action earned. The experiments use it so none of them has counting
//! rules of its own.

use std::io::{BufRead, Write};

use ember_core::{credit, explain, receipt, Entry, Event, Rules};
use serde_json::{json, Value};

fn main() {
    let mut events: Vec<Event> = std::io::stdin()
        .lock()
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| {
            let v: Value = serde_json::from_str(&line).ok()?;
            // A ledger line has the event inside it.
            serde_json::from_value(v.get("event").cloned().unwrap_or(v)).ok()
        })
        .collect();
    events.sort_by_key(|e| e.ts);
    let totals: serde_json::Map<String, Value> = credit(&events, Rules::default())
        .into_iter()
        .map(|(name, t)| {
            let t = json!({"you": t.credited, "inferred": t.inferred, "ai_alone": t.agent_alone, "prompts": t.prompts});
            (name, t)
        })
        .collect();
    let whys: Vec<Value> = explain(&events, Rules::default())
        .into_iter()
        .map(|w| {
            json!({"ts": w.ts, "project": w.project, "tool": w.tool, "action": w.action,
                   "earned": w.earned, "reason": format!("{:?}", w.reason)})
        })
        .collect();
    // What a reviewer would be told about a receipt for each project.
    let mut ledger: Vec<Entry> = Vec::new();
    for e in &events {
        ledger.push(Entry::next(ledger.last(), e.clone()));
    }
    let reviews: serde_json::Map<String, Value> = totals
        .keys()
        .map(|name| {
            let r = receipt::review(&receipt::build(
                &ledger,
                name,
                i64::MIN,
                i64::MAX,
                Vec::new(),
            ));
            (name.clone(), json!({"holds": r.flags, "notes": r.notes}))
        })
        .collect();
    let out =
        json!({"reviews": reviews, "events": events.len(), "totals": totals, "actions": whys});
    writeln!(std::io::stdout(), "{out}").unwrap();
}
