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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_registration_applies_in_order() {
        let mut calls = Vec::new();
        register(|operation, step| {
            calls.push((operation, step));
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(
            calls,
            STEPS.map(|step| (Operation::Apply, step)).to_vec()
        );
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
        assert_eq!(
            failure.cleanup_error,
            Some((Step::LanguageProfile, "undo"))
        );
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
