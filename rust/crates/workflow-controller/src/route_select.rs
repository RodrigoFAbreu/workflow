//! Choose a route from a fallback chain.

use crate::errors::ControllerError;
use crate::routing::ResolvedRoute;

pub const CAUSE_LAUNCHER_UNAVAILABLE: &str = "launcher_unavailable";
pub const CAUSE_USAGE_HELD: &str = "usage_held";
pub const CAUSES: &[&str] = &[CAUSE_LAUNCHER_UNAVAILABLE, CAUSE_USAGE_HELD];
pub const CHOSEN: &str = "chosen";
pub const HELD: &str = "held";
pub const UNAVAILABLE: &str = "unavailable";

pub fn usage_provider(harness_name: &str) -> Result<&'static str, ControllerError> {
    Ok(
        if crate::harness::get(harness_name)?.family == "anthropic" {
            "claude"
        } else {
            "codex"
        },
    )
}

pub trait Hold {
    fn waitable(&self) -> bool;
    fn resume_at(&self) -> Option<f64>;
}

pub enum Admission<H> {
    Token(Option<String>),
    Hold(H),
}

#[derive(Debug)]
pub struct Selection<E, H> {
    pub outcome: &'static str,
    pub skipped: Vec<(usize, String, &'static str)>,
    pub position: Option<usize>,
    pub route: Option<ResolvedRoute>,
    pub token: Option<String>,
    pub hold: Option<H>,
    pub error: Option<E>,
}

pub fn select<E, H: Hold>(
    chain: &[ResolvedRoute],
    mut unavailable: impl FnMut(&ResolvedRoute) -> Option<E>,
    mut admit: impl FnMut(&ResolvedRoute, &str) -> Admission<H>,
) -> Result<Selection<E, H>, ControllerError> {
    let mut skipped = Vec::new();
    let mut holds: Vec<H> = Vec::new();
    let mut held_providers = Vec::new();
    let mut first_error = None;
    for (position, entry) in chain.iter().enumerate() {
        if let Some(error) = unavailable(entry) {
            if first_error.is_none() {
                first_error = Some(error);
            }
            skipped.push((position, entry.harness.clone(), CAUSE_LAUNCHER_UNAVAILABLE));
            continue;
        }
        let provider = usage_provider(&entry.harness)?;
        if held_providers.contains(&provider) {
            skipped.push((position, entry.harness.clone(), CAUSE_USAGE_HELD));
            continue;
        }
        match admit(entry, provider) {
            Admission::Token(token) => {
                return Ok(Selection {
                    outcome: CHOSEN,
                    skipped,
                    position: Some(position),
                    route: Some(entry.clone()),
                    token,
                    hold: None,
                    error: None,
                })
            }
            Admission::Hold(hold) => {
                held_providers.push(provider);
                holds.push(hold);
                skipped.push((position, entry.harness.clone(), CAUSE_USAGE_HELD));
            }
        }
    }
    if !holds.is_empty() {
        let mut best = None;
        for (index, hold) in holds.iter().enumerate() {
            if let Some(time) = hold.resume_at().filter(|_| hold.waitable()) {
                if best.is_none_or(|(_, prior)| time < prior) {
                    best = Some((index, time));
                }
            }
        }
        let index = best.map_or(0, |(index, _)| index);
        return Ok(Selection {
            outcome: HELD,
            skipped,
            position: None,
            route: None,
            token: None,
            hold: Some(holds.remove(index)),
            error: None,
        });
    }
    Ok(Selection {
        outcome: UNAVAILABLE,
        skipped,
        position: None,
        route: None,
        token: None,
        hold: None,
        error: first_error,
    })
}
