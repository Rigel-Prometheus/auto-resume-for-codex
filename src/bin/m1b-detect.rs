//! Temporary M1b test wrapper. Not part of the shipped product.
//!
//! Checks whether desktop-app chats appear in the default `thread/list`, then
//! matches a focused (or simulated) window title against the list. The
//! `--title` override lets the matcher be tested without Accessibility access.

use anyhow::{Context, Result};
use auto_resume::codex::{AppServer, ThreadSummary};
use auto_resume::detection::{focused_codex_title, match_title_with_schedules, TitleProbe};
use auto_resume::store::Store;
use clap::Parser;
use serde_json::json;

#[derive(Parser)]
#[command(name = "m1b-detect", about = "Temporary M1b session-recognition check")]
struct Args {
    /// Simulated window title; skips the OS probe.
    #[arg(long)]
    title: Option<String>,
    /// Explicit sourceKinds, comma separated (e.g. cli,vscode).
    #[arg(long, value_delimiter = ',')]
    source_kinds: Option<Vec<String>>,
    /// Name expected to be present in the default list.
    #[arg(long)]
    expect_name: Option<String>,
    /// Print the full result as JSON.
    #[arg(long)]
    json: bool,
}

fn thread_json(t: &ThreadSummary) -> serde_json::Value {
    json!({
        "id": t.id,
        "name": t.name,
        "source": t.source,
        "threadSource": t.thread_source,
        "updatedAt": t.updated_at,
        "recencyAt": t.recency_at,
        "cwd": t.cwd,
        "preview": t.preview,
    })
}

fn main() -> Result<()> {
    let args = Args::parse();

    let mut app = AppServer::start().context("start read-only app-server")?;
    let default = app
        .thread_list(None)
        .context("thread/list with server default sourceKinds")?;
    let explicit = match args.source_kinds.as_deref() {
        Some(k) if !k.is_empty() => Some(app.thread_list(Some(k))?),
        _ => None,
    };

    let expected_present = args.expect_name.as_ref().map(|want| {
        default
            .iter()
            .any(|t| t.name.as_deref() == Some(want.as_str()))
    });

    let probe = match args.title {
        Some(ref t) => TitleProbe::Available(t.clone()),
        None => focused_codex_title(),
    };
    let title = match &probe {
        TitleProbe::Available(t) => t.clone(),
        TitleProbe::Unavailable(_) => String::new(),
    };
    let schedules = Store::open()
        .and_then(|s| s.scheduled_threads())
        .unwrap_or_default();
    let matched = if title.is_empty() {
        None
    } else {
        Some(match_title_with_schedules(&title, &default, &schedules))
    };

    if args.json {
        let out = json!({
            "default": {
                "count": default.len(),
                "threads": default.iter().map(thread_json).collect::<Vec<_>>(),
                "expectedNamePresent": expected_present,
            },
            "explicitSourceKinds": args.source_kinds,
            "explicit": explicit.as_ref().map(|v| {
                json!({
                    "count": v.len(),
                    "threads": v.iter().map(thread_json).collect::<Vec<_>>(),
                })
            }),
            "titleProbe": probe,
            "match": matched,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!("== default thread/list ==");
    println!("count: {}", default.len());
    for t in &default {
        println!(
            "  {} | source={:?} | cwd={:?} | {:?}",
            t.name.as_deref().unwrap_or("<unnamed>"),
            t.source,
            t.cwd,
            t.id
        );
        if let Some(p) = &t.preview {
            println!("      preview: {}", p.chars().take(80).collect::<String>());
        }
    }
    if let Some(want) = args.expect_name {
        println!(
            "expected `{want}` present: {}",
            if expected_present == Some(true) {
                "YES"
            } else {
                "NO"
            }
        );
    }

    if let Some(kinds) = args.source_kinds {
        println!("\n== explicit thread/list sourceKinds={kinds:?} ==");
        if let Some(v) = &explicit {
            println!("count: {}", v.len());
            for t in v {
                println!("  {} | {:?}", t.name.as_deref().unwrap_or("<unnamed>"), t.id);
            }
        } else {
            println!("(no explicit list requested)");
        }
    }

    println!("\n== title probe ==");
    match &probe {
        TitleProbe::Available(t) => println!("title: {t}"),
        TitleProbe::Unavailable(e) => println!("unavailable: {e}"),
    }
    if let Some(m) = &matched {
        println!("\n== match ==");
        println!(
            "tier={} confidence={:.2} ambiguous={}",
            m.tier, m.confidence, m.ambiguous
        );
        if let Some(r) = &m.resolved {
            println!(
                "resolved: {} | {:?} | source={:?} | {}",
                r.name,
                r.id,
                r.source,
                if r.scheduled { "already scheduled" } else { "no schedule" }
            );
        } else {
            println!("resolved: none (picker fallback)");
        }
        for c in m.candidates.iter().take(5) {
            println!(
                "  candidate: {} | {:?} | {:.2} | {} | last activity {}",
                c.name,
                c.id,
                c.score,
                if c.scheduled {
                    match c.scheduled_at {
                        Some(t) => format!("scheduled {}", t.with_timezone(&chrono::Local).format("%m-%d %H:%M")),
                        None => "scheduled (time pending)".to_string(),
                    }
                } else {
                    "no schedule".to_string()
                },
                c.updated_at
                    .and_then(|ts| chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0))
                    .map(|t| t.with_timezone(&chrono::Local).format("%m-%d %H:%M").to_string())
                    .unwrap_or_else(|| "unknown".into())
            );
        }
    }
    Ok(())
}
