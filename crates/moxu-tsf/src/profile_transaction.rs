//! Pure transaction ordering for the existing disposable profile helper.
//! No registry or COM operations here. Only the caller's explicit backend
//! may apply steps after independently checking ownership and absence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Service,
    LanguageProfile,
    KeyboardCategory,
    Enabled,
}

const STEPS: [Step; 4] = [
    Step::Service,
    Step::LanguageProfile,
    Step::KeyboardCategory,
    Step::Enabled,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Apply,
    Undo,
}

#[derive(Debug)]
pub struct Failure<E> {
    /// A failed operation may have partial effects. Its absence has not
    /// been established, even when all confirmed steps were undone.
    pub uncertain: Step,
    pub cause: E,
    /// Confirmed steps whose cleanup has not been established.
    pub remaining: Vec<Step>,
    pub cleanup_error: Option<(Step, E)>,
}

/// Execute the four existing profile steps in order. On failure, undo
/// confirmed steps in reverse. Stop on the first cleanup error so a
/// dependent parent's removal cannot hide an incomplete child cleanup.
/// The failed apply itself is uncertain: independent status inspection
/// and VM recovery remain mandatory, regardless of rollback result.
pub fn register<E>(
    mut operation: impl FnMut(Operation, Step) -> Result<(), E>,
) -> Result<(), Failure<E>> {
    let mut completed = Vec::with_capacity(STEPS.len());
    for step in STEPS {
        if let Err(cause) = operation(Operation::Apply, step) {
            let mut cleanup_error = None;
            while let Some(&last) = completed.last() {
                if let Err(error) = operation(Operation::Undo, last) {
                    cleanup_error = Some((last, error));
                    break;
                }
                completed.pop();
            }
            return Err(Failure {
                uncertain: step,
                cause,
                remaining: completed,
                cleanup_error,
            });
        }
        completed.push(step);
    }
    Ok(())
}

#[derive(Debug)]
pub struct RemovalFailure<E> {
    /// The failed removal may have had partial effects.
    pub uncertain: Step,
    pub cause: E,
    /// Failed and not-yet-attempted removals, in dependency order.
    pub remaining: Vec<Step>,
}

/// Reverse a previously established profile. The caller independently
/// verifies ownership and state before invoking this helper. A failed
/// step prevents further removal of its prerequisites. Never retry an
/// uncertain operation or report absence without a separate inspection.
pub fn unregister<E>(mut undo: impl FnMut(Step) -> Result<(), E>) -> Result<(), RemovalFailure<E>> {
    for (index, &step) in STEPS.iter().enumerate().rev() {
        if let Err(cause) = undo(step) {
            return Err(RemovalFailure {
                uncertain: step,
                cause,
                remaining: STEPS[..=index].to_vec(),
            });
        }
    }
    Ok(())
}

/// Independent observation of one expected profile component.
/// A failed query is Unknown, never Absent. Matching metadata alone
/// does not establish that the installation owns the component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Absent,
    Matching,
    Conflicting,
    Unknown,
}

/// Supplied by a separate trusted installation inventory, not by the
/// profile description, a CLI flag, or the success of a prior mutation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    Confirmed,
    Unproven,
    Conflicting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileObservation {
    pub com_server: Observation,
    pub service: Observation,
    pub language_profile: Observation,
    pub keyboard_category: Observation,
    pub enabled: Observation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reconciliation {
    Absent,
    OwnedComplete,
    OwnedIncomplete,
    Conflict,
    Uncertain,
}

/// Read-only classification for a reconciliation report. No returned
/// value authorizes an apply, removal, retry or active TIP. Observations
/// must come from an independent complete inspection of the same
/// installation; production observation/ownership providers are separate.
pub fn reconcile(profile: ProfileObservation, ownership: Ownership) -> Reconciliation {
    let steps = [
        profile.com_server,
        profile.service,
        profile.language_profile,
        profile.keyboard_category,
        profile.enabled,
    ];
    if ownership == Ownership::Conflicting || steps.contains(&Observation::Conflicting) {
        return Reconciliation::Conflict;
    }
    if steps.contains(&Observation::Unknown) {
        return Reconciliation::Uncertain;
    }
    if steps.iter().all(|step| *step == Observation::Absent) {
        return Reconciliation::Absent;
    }
    if ownership != Ownership::Confirmed {
        return Reconciliation::Uncertain;
    }
    if steps.iter().all(|step| *step == Observation::Matching) {
        Reconciliation::OwnedComplete
    } else {
        Reconciliation::OwnedIncomplete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconciliation_never_conflates_partial_or_unknown_with_absence() {
        use Observation::{Absent, Conflicting, Matching, Unknown};
        use Ownership::{Confirmed, Unproven};
        use Reconciliation::{Conflict, OwnedComplete, OwnedIncomplete, Uncertain};

        let empty = ProfileObservation {
            com_server: Absent,
            service: Absent,
            language_profile: Absent,
            keyboard_category: Absent,
            enabled: Absent,
        };
        let complete = ProfileObservation {
            com_server: Matching,
            service: Matching,
            language_profile: Matching,
            keyboard_category: Matching,
            enabled: Matching,
        };
        assert_eq!(reconcile(empty, Unproven), Reconciliation::Absent);
        assert_eq!(reconcile(complete, Confirmed), OwnedComplete);
        assert_eq!(reconcile(complete, Unproven), Uncertain);
        // Even if no TSF service is enumerated, unobserved enablement
        // metadata must not be classified as complete absence.
        let unobserved_enablement = ProfileObservation {
            enabled: Unknown,
            ..empty
        };
        assert_eq!(reconcile(unobserved_enablement, Unproven), Uncertain);
        for (i, observation) in [Absent, Matching, Conflicting, Unknown]
            .into_iter()
            .cycle()
            .take(20)
            .enumerate()
        {
            // Exercise each state at each component while the others match.
            let mut steps = [Matching; 5];
            steps[i / 4] = observation;
            let profile = ProfileObservation {
                com_server: steps[4],
                service: steps[0],
                language_profile: steps[1],
                keyboard_category: steps[2],
                enabled: steps[3],
            };
            let expected = match observation {
                Absent => OwnedIncomplete,
                Matching => OwnedComplete,
                Conflicting => Conflict,
                Unknown => Uncertain,
            };
            assert_eq!(reconcile(profile, Confirmed), expected);
            assert_eq!(
                reconcile(profile, Unproven),
                if observation == Conflicting {
                    Conflict
                } else {
                    Uncertain
                }
            );
        }
        assert_eq!(
            reconcile(
                ProfileObservation {
                    enabled: Unknown,
                    ..empty
                },
                Confirmed
            ),
            Uncertain
        );
        assert_eq!(
            reconcile(
                ProfileObservation {
                    keyboard_category: Matching,
                    ..empty
                },
                Confirmed
            ),
            OwnedIncomplete
        );
        assert_eq!(reconcile(empty, Ownership::Conflicting), Conflict);
    }

    #[test]
    fn removal_is_reverse_order_and_stops_at_every_failure() {
        let mut calls = Vec::new();
        unregister(|step| {
            calls.push(step);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(calls, STEPS.into_iter().rev().collect::<Vec<_>>());

        for (index, failed) in STEPS.into_iter().enumerate() {
            let mut calls = Vec::new();
            let failure = unregister(|step| {
                calls.push(step);
                if step == failed {
                    Err("remove")
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert_eq!(failure.uncertain, failed);
            assert_eq!(failure.cause, "remove");
            assert_eq!(failure.remaining, STEPS[..=index]);
            assert_eq!(
                calls,
                STEPS[index..].iter().rev().copied().collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn successful_registration_applies_in_order() {
        let mut calls = Vec::new();
        register(|operation, step| {
            calls.push((operation, step));
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(calls, STEPS.map(|step| (Operation::Apply, step)).to_vec());
    }

    #[test]
    fn every_failed_apply_undoes_only_confirmed_steps() {
        for (index, failed) in STEPS.into_iter().enumerate() {
            let mut calls = Vec::new();
            let failure = register(|operation, step| {
                calls.push((operation, step));
                if operation == Operation::Apply && step == failed {
                    Err("apply")
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert_eq!(failure.uncertain, failed);
            assert_eq!(failure.cause, "apply");
            assert!(failure.remaining.is_empty());
            assert!(failure.cleanup_error.is_none());
            let expected: Vec<_> = STEPS[..=index]
                .iter()
                .map(|&step| (Operation::Apply, step))
                .chain(
                    STEPS[..index]
                        .iter()
                        .rev()
                        .map(|&step| (Operation::Undo, step)),
                )
                .collect();
            assert_eq!(calls, expected);
        }
    }

    #[test]
    fn failed_cleanup_retains_unresolved_prefix() {
        let mut calls = Vec::new();
        let failure = register(|operation, step| {
            calls.push((operation, step));
            match (operation, step) {
                (Operation::Apply, Step::Enabled) => Err("apply"),
                (Operation::Undo, Step::LanguageProfile) => Err("undo"),
                _ => Ok(()),
            }
        })
        .unwrap_err();
        assert_eq!(failure.uncertain, Step::Enabled);
        assert_eq!(
            failure.remaining,
            vec![Step::Service, Step::LanguageProfile]
        );
        assert_eq!(failure.cleanup_error, Some((Step::LanguageProfile, "undo")));
        assert_eq!(
            calls,
            vec![
                (Operation::Apply, Step::Service),
                (Operation::Apply, Step::LanguageProfile),
                (Operation::Apply, Step::KeyboardCategory),
                (Operation::Apply, Step::Enabled),
                (Operation::Undo, Step::KeyboardCategory),
                (Operation::Undo, Step::LanguageProfile),
            ]
        );
    }
}
