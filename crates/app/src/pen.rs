// SPDX-License-Identifier: GPL-2.0-or-later
//! Writing with the pen (spec 002 FR-002, Scenario 2) through the system's pen interface for
//! apps, `glassine_handwriting_v1` (GlassineOS/handwriting spec 004). The compositor passes the
//! strokes written in the writing area, and its handwriting service reads them: a reading
//! while the person writes, ranked candidates at a pause. This module holds the protocol's
//! bindings and what has arrived so far; the window sends the requests and draws the result.

use crate::scene::Ink;
use std::sync::Arc;

#[allow(clippy::all, non_camel_case_types, unused_imports, unused_variables, dead_code)]
pub mod proto {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/glassine-handwriting-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/glassine-handwriting-v1.xml");
}

/// How many candidates are offered at most.
pub const MAX_CANDIDATES: usize = 5;

/// What the person did with a reading (the protocol's `action`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// candidate `rank` (0 is the best) was picked
    Picked(u32),
    /// the best candidate was taken as it is
    Accepted,
    /// the writing was thrown away
    Discarded,
}

/// What the pen interface has told so far about the writing in the area.
#[derive(Debug, Default)]
pub struct Pen {
    strokes: Vec<Ink>,
    arriving: Vec<(f32, f32)>,
    /// the best reading so far, while the person writes
    reading: String,
    /// the newest set of candidates: its serial, the texts by rank, whether it is complete
    serial: Option<u32>,
    candidates: Vec<String>,
    complete: bool,
}

/// The points of a `points` event: 6 int32 per point (x, y as wl_fixed, time, pressure, tilt x,
/// tilt y), little-endian as the compositor sends them.
pub fn points(bytes: &[u8]) -> Vec<(f32, f32)> {
    bytes
        .chunks_exact(24)
        .map(|p| {
            let f = |i: usize| i32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]) as f32 / 256.0;
            (f(0), f(4))
        })
        .collect()
}

impl Pen {
    /// A part of the points of stroke `id` (raw ones only; neatening is off).
    pub fn on_points(&mut self, bytes: &[u8]) {
        self.arriving.extend(points(bytes));
    }

    /// The pen lifted: the points gathered are stroke `id`. New writing makes the earlier
    /// candidates stale: they are shown again when the next ones arrive.
    pub fn on_stroke(&mut self, id: u32) {
        let pts = std::mem::take(&mut self.arriving);
        if !pts.is_empty() {
            self.strokes.retain(|s| s.id != id);
            self.strokes.push(Ink { id, n: pts.len(), pts: Arc::new(pts) });
        }
        self.complete = false;
    }

    pub fn on_reading(&mut self, text: &str) {
        self.reading = text.to_string();
    }

    pub fn on_candidate(&mut self, serial: u32, rank: u32, text: &str) {
        if self.serial != Some(serial) {
            self.serial = Some(serial);
            self.candidates.clear();
            self.complete = false;
        }
        let r = rank as usize;
        if r < MAX_CANDIDATES {
            if self.candidates.len() <= r {
                self.candidates.resize(r + 1, String::new());
            }
            self.candidates[r] = text.to_string();
        }
    }

    pub fn on_candidates_done(&mut self, serial: u32, count: u32) {
        if self.serial != Some(serial) {
            self.serial = Some(serial);
            self.candidates.clear();
        }
        self.complete = true;
        if count == 0 {
            self.candidates.clear();
        }
    }

    /// One event of the pen interface. Returns whether something to draw changed.
    pub fn event(&mut self, e: proto::glassine_handwriting_v1::Event) -> bool {
        use proto::glassine_handwriting_v1::{Event, Kind};
        match e {
            Event::Points { kind, points, .. } => {
                if matches!(kind.into_result(), Ok(Kind::Raw)) {
                    self.on_points(&points);
                }
                false
            }
            Event::Stroke { stroke } => {
                self.on_stroke(stroke);
                true
            }
            Event::Reading { text, .. } => {
                self.on_reading(&text);
                true
            }
            Event::Candidate { serial, rank, text, .. } => {
                self.on_candidate(serial, rank, &text);
                false
            }
            Event::CandidatesDone { serial, count } => {
                self.on_candidates_done(serial, count);
                true
            }
            // neatened strokes are not asked for; the answer to a report changes nothing shown
            _ => false,
        }
    }

    /// Empties everything: after the writing was taken or thrown away.
    pub fn clear(&mut self) {
        *self = Pen::default();
    }

    pub fn is_empty(&self) -> bool {
        self.strokes.is_empty()
    }

    pub fn serial(&self) -> Option<u32> {
        self.serial
    }

    /// The text to check: the best candidate once there are candidates, else the reading so far.
    pub fn text(&self) -> &str {
        match self.candidates.first().filter(|c| !c.is_empty()) {
            Some(c) if self.complete => c,
            _ => &self.reading,
        }
    }

    /// The candidates the person can pick (the best first), when the set is complete.
    pub fn candidates(&self) -> &[String] {
        if self.complete {
            &self.candidates
        } else {
            &[]
        }
    }

    /// Writing has stopped and was read: there is something to confirm.
    pub fn has_text(&self) -> bool {
        !self.text().trim().is_empty()
    }

    /// The strokes to draw.
    pub fn ink(&self) -> Vec<Ink> {
        self.strokes.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pts(v: &[(i32, i32)]) -> Vec<u8> {
        v.iter()
            .flat_map(|(x, y)| {
                [x * 256, y * 256, 0, 100, 0, 0].into_iter().flat_map(|n: i32| n.to_le_bytes()).collect::<Vec<u8>>()
            })
            .collect()
    }

    #[test]
    fn points_are_x_and_y_in_fixed_point() {
        assert_eq!(points(&pts(&[(10, 20), (11, 21)])), vec![(10.0, 20.0), (11.0, 21.0)]);
        assert!(points(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn strokes_arrive_in_parts_and_end_with_the_stroke_event() {
        let mut p = Pen::default();
        p.on_points(&pts(&[(1, 1), (2, 2)]));
        p.on_points(&pts(&[(3, 3)]));
        assert!(p.is_empty(), "not a stroke before the pen lifts");
        p.on_stroke(0);
        assert_eq!(p.ink().len(), 1);
        assert_eq!(p.ink()[0].n, 3);
        p.on_points(&pts(&[(5, 5), (6, 6)]));
        p.on_stroke(1);
        assert_eq!(p.ink().len(), 2);
    }

    #[test]
    fn the_reading_shows_while_writing_and_the_best_candidate_at_the_pause() {
        let mut p = Pen::default();
        p.on_reading("hel");
        assert_eq!(p.text(), "hel");
        assert!(p.candidates().is_empty());
        p.on_candidate(7, 1, "hella");
        p.on_candidate(7, 0, "hello");
        p.on_candidate(7, 2, "hells");
        assert_eq!(p.text(), "hel", "the set is not complete yet");
        p.on_candidates_done(7, 3);
        assert_eq!(p.text(), "hello");
        assert_eq!(p.candidates(), ["hello", "hella", "hells"]);
        assert_eq!(p.serial(), Some(7));
        assert!(p.has_text());
    }

    #[test]
    fn a_newer_set_replaces_the_older_and_new_writing_makes_it_stale() {
        let mut p = Pen::default();
        p.on_candidate(1, 0, "a");
        p.on_candidates_done(1, 1);
        p.on_points(&pts(&[(1, 1)]));
        p.on_stroke(2);
        assert!(p.candidates().is_empty(), "stale after a new stroke");
        p.on_candidate(2, 0, "ab");
        p.on_candidate(2, 1, "ah");
        p.on_candidates_done(2, 2);
        assert_eq!(p.candidates(), ["ab", "ah"]);
        p.on_candidates_done(3, 0);
        assert!(p.candidates().is_empty(), "nothing could be read");
    }

    #[test]
    fn the_protocols_events_drive_the_state() {
        use proto::glassine_handwriting_v1::{Event, Kind, Origin};
        use wayland_client::WEnum;
        let mut p = Pen::default();
        let pts_ev = |v: &[(i32, i32)]| Event::Points { stroke: 0, kind: WEnum::Value(Kind::Raw), points: pts(v) };
        assert!(!p.event(pts_ev(&[(5, 5), (9, 9)])));
        // a neat version of the stroke is not drawn: only raw points count
        assert!(!p.event(Event::Points { stroke: 0, kind: WEnum::Value(Kind::Neat), points: pts(&[(1, 1)]) }));
        assert!(p.event(Event::Stroke { stroke: 0 }));
        assert_eq!(p.ink()[0].n, 2);
        assert!(p.event(Event::Reading { text: "he".into(), strokes: vec![] }));
        for (rank, t) in ["hello", "hells"].iter().enumerate() {
            p.event(Event::Candidate {
                serial: 4,
                rank: rank as u32,
                text: t.to_string(),
                origin: WEnum::Value(Origin::Ink),
                fit: 1,
                chars: String::new(),
            });
        }
        assert!(p.event(Event::CandidatesDone { serial: 4, count: 2 }));
        assert_eq!((p.text(), p.serial()), ("hello", Some(4)));
        assert_eq!(p.candidates().len(), 2);
    }

    #[test]
    fn clear_forgets_everything() {
        let mut p = Pen::default();
        p.on_points(&pts(&[(1, 1)]));
        p.on_stroke(0);
        p.on_reading("x");
        p.clear();
        assert!(p.is_empty() && !p.has_text() && p.serial().is_none());
    }
}
