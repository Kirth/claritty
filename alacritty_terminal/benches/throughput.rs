//! Claritty: throughput of the terminal without rendering, `cargo bench -p alacritty_terminal`.
//!
//! Arguments select the inputs to run by name, for example `-- "long lines"`.

use std::time::Instant;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::Processor;

const RUNS: usize = 9;
const BYTES: usize = 64 * 1024 * 1024;

const LONG_LINE: &str = "the quick brown fox jumps over the lazy dog \x1b[31m0123456789\x1b[0m and \
                         some more text here\r\n";

const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";
const COMMAND: &str = "\x1b]133;A\x07$ \x1b]133;B\x07x\r\n\x1b]133;C\x07";

fn throughput(setup: &str, data: &[u8]) -> f64 {
    let mut term = Term::new(Config::default(), &TermSize::new(200, 50), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, setup.as_bytes());

    let start = Instant::now();
    for chunk in data.chunks(64 * 1024) {
        parser.advance(&mut term, chunk);
    }
    data.len() as f64 / start.elapsed().as_secs_f64() / 1e6
}

fn main() {
    let inputs = [
        ("long lines", LONG_LINE),
        ("y", "y\r\n"),
        ("scroll region", "\x1b[2;50r\x1b[50;1Hsome text\n"),
    ];
    let states = [("no marks", ""), ("after a prompt", PROMPT), ("capturing", COMMAND)];

    let selected: Vec<_> = std::env::args().skip(1).filter(|arg| !arg.starts_with('-')).collect();

    println!("median of {RUNS} runs in MB/s (slowest - fastest)");
    for (input, line) in inputs {
        if !selected.is_empty() && !selected.iter().any(|name| name == input) {
            continue;
        }

        let data = line.repeat(BYTES / line.len()).into_bytes();

        // Interleaved, so changes in the load of the machine affect all states.
        let mut results = vec![Vec::new(); states.len()];
        for _ in 0..RUNS {
            for (results, (_, setup)) in results.iter_mut().zip(states) {
                results.push(throughput(setup, &data));
            }
        }

        for (mut results, (state, _)) in results.into_iter().zip(states) {
            results.sort_by(f64::total_cmp);
            let (median, slowest, fastest) = (results[RUNS / 2], results[0], results[RUNS - 1]);
            println!("{input:14} {state:15} {median:6.1} ({slowest:.1} - {fastest:.1})");
        }
    }
}
