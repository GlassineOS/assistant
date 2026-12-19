// SPDX-License-Identifier: GPL-2.0-or-later
//! Sound through a real PipeWire: the speech player and the recorder against a null sink named
//! "Speaker" (the recorder listens to its monitor). Needs a running PipeWire with that sink, so
//! it is ignored by `cargo test`; `tools/live-test.sh` starts one in a container and runs
//! `cargo test --test pipewire -- --ignored`.

use glassine_assistant_app::audio::{AudioError, Player, Recorder};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

fn tone(rate: u32, seconds: f64) -> Vec<i16> {
    (0..(rate as f64 * seconds) as usize)
        .map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin() * 12000.0) as i16)
        .collect()
}

fn rms(s: &[i16]) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    (s.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt()
}

#[test]
#[ignore = "needs a running PipeWire with a sink named Speaker"]
fn speech_played_is_heard_and_stop_silences_it_at_once() {
    std::env::set_var("GLASSINE_ASSISTANT_MIC", "Speaker");
    std::env::set_var("GLASSINE_ASSISTANT_MIC_MONITOR", "1");
    std::env::set_var("GLASSINE_ASSISTANT_SPEAKER", "Speaker");
    let rec = Recorder::start().expect("the recorder starts");
    let (tx, rx) = channel();
    let p = Player::start(24000, move |r| {
        let _ = tx.send(r);
    })
    .expect("the player starts");
    // 6 seconds of tone, pushed in sentence-sized parts as the service does
    for part in tone(24000, 6.0).chunks(24000) {
        p.push(part);
    }
    std::thread::sleep(Duration::from_millis(1500));
    let t_stop = Instant::now();
    p.stop();
    std::thread::sleep(Duration::from_millis(1500));
    let r = rec.finish().expect("something was recorded");
    assert_eq!(r.rate, 16000);
    // it was heard while it played ...
    let heard = rms(&r.samples[16000..16000 + 8000]);
    assert!(heard > 2000.0, "the tone was recorded: {heard}");
    // ... and it is silent soon after stop (a little for what the sound server still holds)
    let _ = t_stop;
    let tail = &r.samples[r.samples.len() - 16000..];
    assert!(rms(tail) < 100.0, "silent after stop: {}", rms(tail));
    // stop does not call `done`
    assert!(rx.try_recv().is_err());
}

#[test]
#[ignore = "needs a running PipeWire with a sink named Speaker"]
fn speech_that_is_played_to_its_end_reports_done() {
    std::env::set_var("GLASSINE_ASSISTANT_SPEAKER", "Speaker");
    let (tx, rx) = channel();
    let p = Player::start(24000, move |r| {
        let _ = tx.send(r);
    })
    .expect("the player starts");
    p.push(&tone(24000, 0.8));
    p.finish();
    let t = Instant::now();
    let done = rx.recv_timeout(Duration::from_secs(5)).expect("done is called");
    assert_eq!(done, Ok(()));
    assert!(t.elapsed() > Duration::from_millis(600), "it plays for as long as the speech is: {:?}", t.elapsed());
}

#[test]
#[ignore = "needs a running PipeWire"]
fn no_microphone_is_a_plain_failure_not_a_hang() {
    std::env::set_var("GLASSINE_ASSISTANT_MIC", "no-such-node-anywhere");
    std::env::remove_var("GLASSINE_ASSISTANT_MIC_MONITOR");
    let t = Instant::now();
    // either the start fails, or nothing is recorded; both say so in plain words
    match Recorder::start() {
        Err(e) => assert!(!e.plain(true).is_empty()),
        Ok(r) => {
            std::thread::sleep(Duration::from_millis(500));
            let e = r.finish().expect_err("nothing was recorded");
            assert!(matches!(e, AudioError::Silent | AudioError::NoDevice | AudioError::Other(_)), "{e:?}");
            assert!(e.plain(true).contains("microphone") || e.plain(true).contains("Nothing was heard"));
        }
    }
    assert!(t.elapsed() < Duration::from_secs(10));
}
