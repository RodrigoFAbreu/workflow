//! Choose a route from a fallback chain.

use crate::errors::ControllerError;
use crate::routing::ResolvedRoute;

/// These labels explain why an entry was skipped.
pub const CAUSE_LAUNCHER_UNAVAILABLE: &str = "launcher_unavailable";
pub const CAUSE_USAGE_HELD: &str = "usage_held";
pub const CAUSES: &[&str] = &[CAUSE_LAUNCHER_UNAVAILABLE, CAUSE_USAGE_HELD];

/// These labels describe the outcome of route selection.
pub const CHOSEN: &str = "chosen";
pub const HELD: &str = "held";
pub const UNAVAILABLE: &str = "unavailable";

/// Find the usage provider for a registered harness.
pub fn usage_provider(harness_name: &str) -> Result<&'static str, ControllerError> {
    Ok(
        if crate::harness::get(harness_name)?.family == "anthropic" {
            "claude"
        } else {
            "codex"
        },
    )
}

/// A usage hold that can block admission to a provider.
pub trait Hold {
    /// Report whether the caller can wait for the hold to clear.
    fn waitable(&self) -> bool;
    /// Return when the hold is expected to clear, if known.
    fn resume_at(&self) -> Option<f64>;
}

/// The result of asking a provider to admit a route.
pub enum Admission<H> {
    /// Admission succeeded and may carry a usage token.
    Token(Option<String>),
    /// A usage hold blocked admission.
    Hold(H),
}

/// The outcome of selecting a route from a chain.
#[derive(Debug)]
pub struct Selection<E, H> {
    /// The outcome label for the selection.
    pub outcome: &'static str,
    /// The position, harness and cause for each skipped entry.
    pub skipped: Vec<(usize, String, &'static str)>,
    /// The zero-based position of the chosen route, if any.
    pub position: Option<usize>,
    /// The chosen route, if any.
    pub route: Option<ResolvedRoute>,
    /// The usage token returned when the chosen route was admitted, if any.
    pub token: Option<String>,
    /// The hold to report when usage limits blocked selection.
    pub hold: Option<H>,
    /// The first launcher error when every launcher was unavailable.
    pub error: Option<E>,
}

/// Choose the first usable route or report what blocked selection.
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
