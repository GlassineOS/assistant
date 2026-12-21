// SPDX-License-Identifier: MIT OR LGPL-2.1-or-later
//! glassine-assistant: a small command line client of the assistant service, as an example of
//! the client library.
//!
//!   glassine-assistant hello
//!   glassine-assistant ask TEXT
//!   glassine-assistant transform KIND [LANGUAGE] < text      (summarize, shorten, bullets, fix, rewrite, translate)
//!   glassine-assistant speak TEXT OUT.pcm
//!   glassine-assistant transcribe AUDIOFILE
//!   glassine-assistant describe IMAGEFILE [QUESTION]
//!   glassine-assistant permissions | usage
//!   glassine-assistant model [state | catalog | install [ID] --accept-license [--wait] | cancel | remove]

use glassine_assistant_client::{Client, Error, Options};
use std::io::{Read, Write};

fn run(args: &[String]) -> Result<(), Error> {
    let mut c = Client::connect()?;
    let a = |i: usize| args.get(i).map(String::as_str);
    match a(0) {
        Some("hello") => println!("{}", serde_json_pretty(&c.hello()?)),
        Some("ask") => {
            let r = c.start("answer", serde_json_text(a(1).unwrap_or("")), &Options::default())?;
            let mut it = c.pieces(&r);
            for p in it.by_ref() {
                let p = p?;
                if let Some(t) = p["text"].as_str().filter(|_| p["kind"] == "text") {
                    print!("{t}");
                    let _ = std::io::stdout().flush();
                }
            }
            println!();
        }
        Some("transform") => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            let mut o = Options::default();
            if let Some(l) = a(2) {
                o = o.option("language", l);
            }
            println!("{}", c.transform(a(1).unwrap_or("summarize"), &text, &o)?.text);
        }
        Some("speak") => {
            let out = c.speak(a(1).unwrap_or(""), &Options::default())?;
            let mut f = std::fs::File::create(a(2).unwrap_or("speech.pcm"))?;
            for (_, data) in out.audio {
                f.write_all(&data)?;
            }
        }
        Some("transcribe") => {
            let data = std::fs::read(a(1).unwrap_or(""))?;
            println!("{}", c.transcribe("wav", &data, &Options::default())?.text);
        }
        Some("describe") => {
            let data = std::fs::read(a(1).unwrap_or(""))?;
            let mut o = Options::default();
            if let Some(q) = a(2) {
                o = o.option("question", q);
            }
            println!("{}", c.describe("png", &data, &o)?.text);
        }
        Some("model") => model(&mut c, &args[1..])?,
        Some("permissions") => println!("{}", c.permission_get()?),
        Some("usage") => println!("{}", c.usage_list(None)?),
        _ => {
            eprintln!("usage: glassine-assistant hello | ask TEXT | transform KIND [LANGUAGE] | speak TEXT OUT | transcribe FILE | describe FILE [QUESTION] | permissions | usage | model [state | catalog | install [ID] --accept-license [--wait] | cancel | remove]");
            std::process::exit(2);
        }
    }
    Ok(())
}

/// `model install` is the person's own act: `--accept-license` says they have read the licence
/// (shown by `model state`, with its address). `--wait` follows it to its end and prints a line
/// per change; the exit status is 0 when the model is installed.
fn model(c: &mut Client, a: &[String]) -> Result<(), Error> {
    let flag = |f: &str| a.iter().any(|x| x == f);
    let word = a.iter().find(|x| !x.starts_with("--")).map(String::as_str);
    match word {
        None | Some("state") => println!("{}", serde_json_pretty(&c.model_state()?)),
        Some("catalog") => println!("{}", serde_json_pretty(&c.model_catalog()?)),
        Some("cancel") => println!("{}", serde_json_pretty(&c.model_cancel()?)),
        Some("remove") => println!("{}", serde_json_pretty(&c.model_remove()?)),
        Some("install") => {
            let id =
                a.iter().skip_while(|x| *x != "install").skip(1).find(|x| !x.starts_with("--")).map(String::as_str);
            let mut s = c.model_install(id, flag("--accept-license"), None)?;
            if flag("--wait") {
                let mut last = String::new();
                loop {
                    let p = &s["progress"];
                    let line = match s["state"].as_str().unwrap_or("") {
                        "downloading" | "verifying" | "installing" => format!(
                            "{} {} of {} MB",
                            s["state"].as_str().unwrap_or(""),
                            p["done_bytes"].as_u64().unwrap_or(0) >> 20,
                            p["total_bytes"].as_u64().unwrap_or(0) >> 20
                        ),
                        st => st.to_string(),
                    };
                    if line != last {
                        println!("{line}");
                        last = line;
                    }
                    match s["state"].as_str() {
                        Some("installed") => break,
                        Some("failed") => {
                            eprintln!(
                                "{}: {}",
                                s["error"]["code"].as_str().unwrap_or("failed"),
                                s["error"]["message"].as_str().unwrap_or("")
                            );
                            std::process::exit(1);
                        }
                        Some("none") => {
                            eprintln!("stopped");
                            std::process::exit(1);
                        }
                        _ => {}
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    s = c.model_state()?;
                }
            } else {
                println!("{}", serde_json_pretty(&s));
            }
        }
        Some(w) => {
            eprintln!("glassine-assistant model: unknown {w}");
            std::process::exit(2);
        }
    }
    Ok(())
}

fn serde_json_text(t: &str) -> serde_json::Value {
    serde_json::json!({"text": t})
}

fn serde_json_pretty(v: &serde_json::Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("glassine-assistant: {e}");
        std::process::exit(match e.code() {
            Some("permission-needed") | Some("not-allowed") => 3,
            Some("not-enough-memory") => 4,
            _ => 1,
        });
    }
}
