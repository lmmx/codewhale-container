//! Print the per-run squid fragments the runner would generate, for config
//! validation outside a run (the live suite and CI parse them with squid).
//!
//!   cargo run --example emit-fragments -- allow [GROUP...]
//!   cargo run --example emit-fragments -- broker broker|env|none [KEY]

use codewhale_container::{allow, broker};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = match args.first().map(String::as_str) {
        Some("allow") => allow::compile_allow_fragment(&args[1..], &[]),
        Some("broker") => {
            let mode = broker::AuthMode::parse(args.get(1).map_or("broker", |s| s.as_str()))
                .unwrap_or_else(|e| panic!("{e}"));
            let key = args
                .get(2)
                .map_or("sk-fragmenttest0123456789", |s| s.as_str());
            broker::render_fragment(mode, Some(key))
        }
        _ => Err("usage: emit-fragments allow [GROUP...] | broker MODE [KEY]".to_string()),
    };
    match out {
        Ok(text) => print!("{text}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}
