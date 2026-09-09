//! Filtering for output captured by another process.

use std::borrow::Cow;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use tokf::filter::{self, FilterOptions};
use tokf::history;
use tokf::runner::CommandResult;
use tokf::runtime::Runtime;

use crate::{Cli, generic, marker, resolve};

pub const CCA_PROTOCOL: &str = "cca-v1";
pub const PROCESSOR_FAILURE: i32 = 70;

#[derive(Clone, Copy)]
pub struct ProcessRequest<'a> {
    pub command: Option<&'a str>,
    pub exit_code: Option<i32>,
    pub protocol: Option<&'a str>,
    pub return_processor_status: bool,
}

struct Processed {
    body: String,
    filter_name: String,
    filter_hash: Option<String>,
    elapsed: Duration,
}

#[derive(Clone, Copy)]
struct Tracking<'a> {
    command: &'a str,
    exit_code: i32,
    raw_bytes: usize,
    output_bytes: usize,
    filter_name: Option<&'a str>,
    filter_hash: Option<&'a str>,
    elapsed: Duration,
}

/// Stable, non-executing integration capability probe.
pub fn supports_protocol(protocol: &str) -> i32 {
    i32::from(protocol != CCA_PROTOCOL)
}

pub fn cmd_process(rt: &Runtime, request: ProcessRequest<'_>, cli: &Cli) -> i32 {
    let processor_mode = request.return_processor_status;
    let failure_status = if processor_mode { PROCESSOR_FAILURE } else { 1 };
    if request.protocol.is_some_and(|p| p != CCA_PROTOCOL)
        || (processor_mode && request.protocol != Some(CCA_PROTOCOL))
    {
        eprintln!("[tokf] error: unsupported captured-output protocol");
        return failure_status;
    }
    let (Some(command), Some(exit_code)) = (request.command, request.exit_code) else {
        eprintln!("[tokf] error: --command and --exit-code are required");
        return failure_status;
    };

    let mut raw = Vec::new();
    if let Err(error) = std::io::stdin().read_to_end(&mut raw) {
        eprintln!("[tokf] error reading captured output: {error}");
        return failure_status;
    }

    let result = choose_payload(rt, command, exit_code, &raw, cli);
    let (mut payload, processing_failed) = match result {
        Ok(payload) => (payload, false),
        Err(error) => {
            eprintln!("[tokf] captured-output processing failed: {error:#}");
            (Cow::Borrowed(raw.as_slice()), true)
        }
    };
    if !processor_mode && !cli.no_mask_exit_code && exit_code != 0 && !processing_failed {
        let mut masked = format!("Error: Exit code {exit_code}\n").into_bytes();
        masked.extend_from_slice(payload.as_ref());
        payload = Cow::Owned(masked);
    }
    if let Err(error) = write_complete(payload.as_ref()) {
        eprintln!("[tokf] error writing captured output: {error}");
        return failure_status;
    }
    if processing_failed {
        record_tracking(
            rt,
            Tracking {
                command,
                exit_code,
                raw_bytes: raw.len(),
                output_bytes: raw.len(),
                filter_name: None,
                filter_hash: None,
                elapsed: Duration::ZERO,
            },
        );
        return failure_status;
    }
    if processor_mode || !cli.no_mask_exit_code {
        0
    } else {
        exit_code
    }
}

fn choose_payload<'a>(
    rt: &Runtime,
    command: &str,
    exit_code: i32,
    raw: &'a [u8],
    cli: &Cli,
) -> anyhow::Result<Cow<'a, [u8]>> {
    if cli.no_filter {
        return Ok(Cow::Borrowed(raw));
    }
    let Ok(text) = std::str::from_utf8(raw) else {
        return Ok(Cow::Borrowed(raw));
    };

    let processed = process_text(rt, command, exit_code, text, cli)?;
    if processed.body == text {
        record_tracking(
            rt,
            Tracking {
                command,
                exit_code,
                raw_bytes: raw.len(),
                output_bytes: raw.len(),
                filter_name: Some(&processed.filter_name),
                filter_hash: processed.filter_hash.as_deref(),
                elapsed: processed.elapsed,
            },
        );
        return Ok(Cow::Borrowed(raw));
    }

    if cli.timing {
        eprintln!(
            "[tokf] {} took {:.1}ms",
            processed.filter_name,
            processed.elapsed.as_secs_f64() * 1000.0
        );
    }

    let history_id = history::try_record(
        rt,
        &history::RecordedRun {
            command,
            executed_command: None,
            filter_name: Some(&processed.filter_name),
            raw_output: text,
            filtered_output: &processed.body,
            exit_code,
        },
    )
    .ok_or_else(|| anyhow!("could not store complete raw output in history"))?;

    record_tracking(
        rt,
        Tracking {
            command,
            exit_code,
            raw_bytes: raw.len(),
            output_bytes: processed.body.len(),
            filter_name: Some(&processed.filter_name),
            filter_hash: processed.filter_hash.as_deref(),
            elapsed: processed.elapsed,
        },
    );
    let render_cfg = marker::load_render_config(rt);
    let prefix = marker::render_indicator(render_cfg.show_indicator, Some(history_id));
    let rendered = format!("{prefix}{}\n", processed.body);
    Ok(Cow::Owned(rendered.into_bytes()))
}

fn process_text(
    rt: &Runtime,
    command: &str,
    exit_code: i32,
    text: &str,
    cli: &Cli,
) -> anyhow::Result<Processed> {
    let Some(words) = tokf::rewrite::static_simple_words(command) else {
        return if tokf::rewrite::is_parseable(command) {
            Ok(generic(text, exit_code))
        } else {
            Err(anyhow!("could not parse command identity"))
        };
    };
    dedicated_or_generic(rt, exit_code, text, cli, &words)
}

fn dedicated_or_generic(
    rt: &Runtime,
    exit_code: i32,
    text: &str,
    cli: &Cli,
    words: &[String],
) -> anyhow::Result<Processed> {
    let Some(filter_match) = resolve::find_filter(rt, words, cli.verbose, cli.no_cache, false)?
    else {
        return Ok(generic(text, exit_code));
    };
    let consumed = filter_match.words_consumed;
    let remaining = &words[consumed..];
    let filter_match = resolve::resolve_args_variants(filter_match, remaining, cli.verbose);
    if filter_match.config.run.is_some() || filter_match.config.should_passthrough(remaining) {
        return Ok(generic(text, exit_code));
    }
    let (config, hash) = resolve::resolve_phase_b(filter_match, text, cli.verbose);
    if config.run.is_some() {
        return Ok(generic(text, exit_code));
    }

    let result = CommandResult {
        stdout: text.to_string(),
        stderr: String::new(),
        exit_code,
        combined: text.to_string(),
    };
    let start = Instant::now();
    let filtered = filter::apply(
        &config,
        &result,
        remaining,
        &FilterOptions {
            preserve_color: cli.preserve_color,
        },
    );
    Ok(Processed {
        body: filtered.output,
        filter_name: config.command.first().to_string(),
        filter_hash: Some(hash),
        elapsed: start.elapsed(),
    })
}

fn generic(text: &str, exit_code: i32) -> Processed {
    let start = Instant::now();
    let (filter_name, body) = if exit_code != 0 || generic::err::contains_errors(text) {
        (
            "_builtin/err",
            generic::err::extract_errors(text, exit_code, 3),
        )
    } else if generic::test_run::contains_test_failures(text) {
        (
            "_builtin/test",
            generic::test_run::extract_test_failures(text, exit_code, 5),
        )
    } else {
        (
            "_builtin/summary",
            generic::summary::summarize(text, exit_code, 30),
        )
    };
    Processed {
        body,
        filter_name: filter_name.to_string(),
        filter_hash: None,
        elapsed: start.elapsed(),
    }
}

fn record_tracking(rt: &Runtime, tracking: Tracking<'_>) {
    let command_args = [tracking.command.to_string()];
    resolve::record_run(
        rt,
        &command_args,
        tracking.filter_name,
        tracking.filter_hash,
        tracking.raw_bytes,
        tracking.output_bytes,
        tracking.raw_bytes,
        tracking.elapsed.as_millis(),
        tracking.exit_code,
        false,
    );
    resolve::try_auto_sync(rt);
}

fn write_complete(payload: &[u8]) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(payload)?;
    stdout.flush()
}
