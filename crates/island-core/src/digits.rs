//! A rolling column owns at most two glyphs. A new value retargets the live
//! column immediately, even when the previous roll is still moving.
use crate::{
    SpringPreset,
    layout::TextRun,
    spring::{Limits, Spring},
};
use std::cmp::Ordering;

pub(crate) const TRAVEL: f32 = 12.;

#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    pub ch: char,
    pub offset: Spring,
}
#[derive(Clone, Copy)]
pub(crate) struct Column {
    pub x: f32,
    pub width: f32,
    pub front: Option<Glyph>,
    pub back: Option<Glyph>,
}

#[derive(Clone, Default)]
pub(crate) struct Digits {
    pub columns: Vec<Column>,
}

fn direction(old: &str, new: &str) -> f32 {
    let number = |s: &str| {
        s.trim_matches(|c: char| !(c.is_ascii_digit() || c == '-' || c == '+' || c == '.'))
            .parse::<f64>()
            .ok()
    };
    let order = if let (Some(a), Some(b)) = (number(old), number(new)) {
        b.total_cmp(&a)
    } else {
        let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
        let a = digits(old);
        let b = digits(new);
        let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
        b.len().cmp(&a.len()).then_with(|| b.cmp(a))
    };
    if order == Ordering::Less { -1. } else { 1. }
}

impl Digits {
    pub fn new(run: &TextRun) -> Self {
        // Store units first so carries across 99 ↔ 100 retain their columns.
        let columns = run
            .text
            .content
            .chars()
            .zip(run.cells.iter())
            .map(|(ch, &(x, width))| Column {
                x,
                width,
                front: Some(Glyph {
                    ch,
                    offset: Spring::new(0.),
                }),
                back: None,
            })
            .collect::<Vec<_>>();
        Self {
            columns: columns.into_iter().rev().collect(),
        }
    }
    pub fn update(&mut self, old: &TextRun, new: &TextRun) {
        let travel = TRAVEL * direction(&old.text.content, &new.text.content);
        let mut incoming = new.text.content.chars().rev().zip(new.cells.iter().rev());
        let mut left_edge = new.cells.first().map_or(0., |cell| cell.0);
        let count = self.columns.len().max(new.cells.len());
        self.columns.resize(
            count,
            Column {
                x: 0.,
                width: 0.,
                front: None,
                back: None,
            },
        );
        for col in &mut self.columns {
            let next = incoming.next();
            if let Some((ch, &(x, width))) = next {
                col.x = x;
                col.width = width;
                if col.front.is_some_and(|g| g.ch == ch) {
                    continue;
                }
            } else {
                left_edge -= col.width;
                col.x = left_edge;
                if col.front.is_none() {
                    continue;
                }
            }
            let outgoing = col.front.take();
            let mut incoming_glyph = next.map(|(ch, _)| {
                if let Some(mut previous) = col.back.filter(|g| g.ch == ch) {
                    previous.offset.target = 0.;
                    previous
                } else {
                    let velocity = outgoing.map_or(0., |g| g.offset.velocity());
                    Glyph {
                        ch,
                        offset: Spring::with_velocity(travel, 0., velocity),
                    }
                }
            });
            if next.is_some_and(|(ch, _)| !ch.is_ascii_digit()) {
                if let Some(g) = &mut incoming_glyph {
                    g.offset.snap(0.);
                }
                col.back = None;
            } else {
                col.back = outgoing.filter(|g| g.ch.is_ascii_digit()).map(|mut g| {
                    g.offset.target = -travel;
                    g
                });
            }
            col.front = incoming_glyph;
        }
    }
    pub fn advance(&mut self, dt: f32, reduced: bool) {
        // During an interrupted roll only alpha = 1 - |offset| / TRAVEL is
        // sampled. Express the alpha spring's tolerances and speed in its units.
        let (preset, limits) = if reduced {
            (
                SpringPreset::REDUCED_CONTENT,
                Limits {
                    displacement: Limits::NORMALIZED.displacement * TRAVEL,
                    speed: Limits::NORMALIZED.speed * TRAVEL,
                    max_speed: Limits::NORMALIZED.max_speed * TRAVEL,
                },
            )
        } else {
            (SpringPreset::DIGIT, Limits::DIP)
        };
        for c in &mut self.columns {
            for g in [&mut c.front, &mut c.back].into_iter().flatten() {
                g.offset.advance(dt, preset, limits);
            }
            if c.back.is_some_and(|g| g.offset.is_settled()) {
                c.back = None;
            }
        }
        while self
            .columns
            .last()
            .is_some_and(|c| c.front.is_none() && c.back.is_none())
        {
            self.columns.pop();
        }
        if reduced && self.settled() {
            self.columns.clear();
        }
    }
    pub fn settled(&self) -> bool {
        self.columns
            .iter()
            .all(|c| c.back.is_none() && c.front.is_none_or(|g| g.offset.is_settled()))
    }
}
