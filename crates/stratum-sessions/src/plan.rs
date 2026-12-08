//! The reconcile decision, kept free of tmux so the policy can be tested on
//! its own.
//!
//! [`steps`] says what `apply` will start. It has no way to say "end": no
//! step closes a window or replaces a running command, so an `apply` cannot
//! lose a member's work whatever the declaration says. What the server
//! shows that the declaration does not is reported by [`drift`] and left
//! alone, except tab order, which [`reorder`] fixes on request by swapping
//! declared tabs among the positions they already hold.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::declare::{Declaration, OnExit, Tab};

/// One pane of a window, as tmux reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pane {
    /// tmux's pane identifier, `%N`.
    pub(crate) id: String,
    /// Whether its command has exited.
    pub(crate) dead: bool,
    /// The exit status of a dead pane, when tmux gives one.
    pub(crate) status: Option<i32>,
    /// Whether it is the window's active pane.
    pub(crate) active: bool,
    /// The command running in it now.
    pub(crate) command: String,
}

/// One window of the session, as tmux reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Window {
    /// tmux's window identifier, `@N`; it survives a move.
    pub(crate) id: String,
    /// Its position in the session.
    pub(crate) index: u32,
    /// Its name now.
    pub(crate) name: String,
    /// Whether it is the session's current window.
    pub(crate) active: bool,
    /// The slug `apply` marked it with; `None` for a window the member
    /// opened by hand.
    pub(crate) slug: Option<String>,
    /// The fingerprint of the declaration it was started from.
    pub(crate) fingerprint: Option<String>,
    /// Its panes, in pane order.
    pub(crate) panes: Vec<Pane>,
}

impl Window {
    /// Whether every pane's command has exited. A window the member split
    /// counts as running while any pane is.
    pub(crate) fn exited(&self) -> bool {
        !self.panes.is_empty() && self.panes.iter().all(|pane| pane.dead)
    }

    /// The pane text is sent to: the active one, else the first.
    pub(crate) fn target_pane(&self) -> Option<&Pane> {
        self.panes
            .iter()
            .find(|pane| pane.active)
            .or_else(|| self.panes.first())
    }
}

/// The session as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Observed {
    /// Its windows, by index.
    pub(crate) windows: Vec<Window>,
    /// Slugs `apply` has created in this session since the server started.
    pub(crate) seeded: BTreeSet<String>,
}

impl Observed {
    /// The window marked with this slug; the lowest index when a slug was
    /// copied by hand onto a second window.
    pub(crate) fn window(&self, slug: &str) -> Option<&Window> {
        self.windows
            .iter()
            .find(|window| window.slug.as_deref() == Some(slug))
    }
}

/// Where a declared tab stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    /// A command is running in it.
    Running,
    /// Its command has exited and the window remains (`on_exit = "restart"`).
    Exited,
    /// It has not been created in this session.
    Missing,
    /// It was created, then closed (`on_exit = "leave"`); `apply` leaves it.
    Closed,
}

/// The state of one declared tab.
pub(crate) fn state(tab: &Tab, observed: Option<&Observed>) -> State {
    let Some(observed) = observed else {
        return State::Missing;
    };
    match observed.window(&tab.slug) {
        Some(window) if window.exited() => State::Exited,
        Some(_) => State::Running,
        None if tab.on_exit == OnExit::Leave && observed.seeded.contains(&tab.slug) => {
            State::Closed
        }
        None => State::Missing,
    }
}

/// Whether `apply` opens again a tab that was created and then closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reopen {
    /// Leave closed tabs closed.
    No,
    /// Open them again (`apply --reopen`).
    Yes,
}

/// One thing `apply` will start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// Create the session with this tab as its first window.
    NewSession {
        /// The tab.
        slug: String,
    },
    /// Open a window for this tab.
    NewWindow {
        /// The tab.
        slug: String,
        /// The index to open it at. In a session this run creates, it is
        /// counted from the first window's index.
        index: u32,
    },
    /// Start the tab's command again in a pane whose command has exited.
    Respawn {
        /// The tab.
        slug: String,
        /// The dead pane.
        pane: String,
    },
}

/// What `apply` will start to bring the session to the declaration.
///
/// A tab with a running command yields no step, whatever changed in the
/// declaration. A tab that was created and then closed yields none either,
/// unless it restarts on exit or `reopen` asks.
pub(crate) fn steps(
    declaration: &Declaration,
    observed: Option<&Observed>,
    reopen: Reopen,
) -> Vec<Step> {
    let Some(observed) = observed else {
        return declaration
            .tabs
            .iter()
            .zip(0u32..)
            .map(|(tab, position)| {
                let slug = tab.slug.clone();
                if position == 0 {
                    Step::NewSession { slug }
                } else {
                    Step::NewWindow {
                        slug,
                        index: position,
                    }
                }
            })
            .collect();
    };
    let mut used: BTreeSet<u32> = observed.windows.iter().map(|w| w.index).collect();
    let mut out = Vec::new();
    for (tab, position) in declaration.tabs.iter().zip(0u32..) {
        match state(tab, Some(observed)) {
            State::Running => {}
            State::Exited => {
                let pane = observed
                    .window(&tab.slug)
                    .and_then(|window| window.panes.first());
                if let (OnExit::Restart, Some(pane)) = (tab.on_exit, pane) {
                    out.push(Step::Respawn {
                        slug: tab.slug.clone(),
                        pane: pane.id.clone(),
                    });
                }
            }
            State::Closed if reopen == Reopen::No => {}
            State::Closed | State::Missing => {
                // Its declared position when that index is free, else after
                // the last window: an existing window is never moved aside.
                let index = if used.contains(&position) {
                    used.last().map_or(0, |last| last + 1)
                } else {
                    position
                };
                used.insert(index);
                out.push(Step::NewWindow {
                    slug: tab.slug.clone(),
                    index,
                });
            }
        }
    }
    out
}

/// What kind of difference a [`Drift`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DriftKind {
    /// The declaration changed after the tab's running command started.
    Changed,
    /// The window's name is not the declared name.
    Renamed,
    /// A tab that closes with its command was created and has closed.
    Closed,
    /// A window marked by `apply` whose tab is disabled or no longer
    /// declared.
    Undeclared,
    /// A second window carries a slug another window already has.
    Duplicate,
    /// The declared tabs are open in another order than declared.
    Order,
}

/// A difference between the session and the declaration that `apply` does
/// not fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Drift {
    /// The kind of difference.
    pub(crate) kind: DriftKind,
    /// The tab it concerns, when it concerns one.
    pub(crate) slug: Option<String>,
    /// What differs and what the member can do about it.
    pub(crate) detail: String,
}

/// Every difference `apply` leaves alone, in a stable order.
pub(crate) fn drift(declaration: &Declaration, observed: &Observed) -> Vec<Drift> {
    let mut out = Vec::new();
    for tab in &declaration.tabs {
        let slug = Some(tab.slug.clone());
        let Some(window) = observed.window(&tab.slug) else {
            if state(tab, Some(observed)) == State::Closed {
                out.push(Drift {
                    kind: DriftKind::Closed,
                    slug,
                    detail: format!(
                        "`{}` was closed and is left closed; `stratum-sessions apply --reopen` \
                         opens it again",
                        tab.slug
                    ),
                });
            }
            continue;
        };
        if !window.exited() && window.fingerprint.as_deref() != Some(&tab.fingerprint()) {
            out.push(Drift {
                kind: DriftKind::Changed,
                slug: slug.clone(),
                detail: format!(
                    "`{}` is running what was declared when it started, not what is declared \
                     now; it is left running. Close the tab, then `stratum-sessions apply \
                     --reopen` starts the declared command",
                    tab.slug
                ),
            });
        }
        if window.name != tab.name {
            out.push(Drift {
                kind: DriftKind::Renamed,
                slug,
                detail: format!(
                    "`{}` is named `{}` here; the declaration names it `{}`",
                    tab.slug,
                    printable(&window.name),
                    tab.name
                ),
            });
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for window in &observed.windows {
        let Some(slug) = window.slug.as_deref() else {
            continue;
        };
        if !seen.insert(slug) {
            out.push(Drift {
                kind: DriftKind::Duplicate,
                slug: Some(slug.to_owned()),
                detail: format!(
                    "window {} also carries the slug `{slug}`; the lower window is the tab",
                    window.index
                ),
            });
        } else if declaration.tab(slug).is_none() {
            let why = if declaration.disabled.iter().any(|d| d == slug) {
                "is disabled"
            } else {
                "is no longer declared"
            };
            out.push(Drift {
                kind: DriftKind::Undeclared,
                slug: Some(slug.to_owned()),
                detail: format!(
                    "`{slug}` {why} and is still open at window {}; it is left open",
                    window.index
                ),
            });
        }
    }
    let (open, declared) = orders(declaration, observed);
    if open != declared {
        out.push(Drift {
            kind: DriftKind::Order,
            slug: None,
            detail: format!(
                "tabs are open as {}; declared as {}. `stratum-sessions apply --reorder` \
                 rearranges them",
                open.join(", "),
                declared.join(", ")
            ),
        });
    }
    out
}

/// A window name for a message: control characters become `?`.
fn printable(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// The open declared tabs' slugs, as they are open and as declared.
fn orders<'a>(declaration: &'a Declaration, observed: &Observed) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut open: Vec<(u32, &str)> = declaration
        .tabs
        .iter()
        .filter_map(|tab| Some((observed.window(&tab.slug)?.index, tab.slug.as_str())))
        .collect();
    let declared: Vec<&str> = open.iter().map(|(_, slug)| *slug).collect();
    open.sort_unstable();
    (open.into_iter().map(|(_, slug)| slug).collect(), declared)
}

/// Two windows to exchange places, by window identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Swap {
    /// The window that belongs at the position.
    pub(crate) wanted: String,
    /// The window that is there now.
    pub(crate) there: String,
}

/// The swaps that put the open declared tabs in declared order, using only
/// the positions those tabs already hold. A window the member opened by
/// hand, and a tab that is no longer declared, keep their index.
pub(crate) fn reorder(declaration: &Declaration, observed: &Observed) -> Vec<Swap> {
    let wanted: Vec<&Window> = declaration
        .tabs
        .iter()
        .filter_map(|tab| observed.window(&tab.slug))
        .collect();
    let mut there: Vec<&Window> = wanted.clone();
    there.sort_by_key(|window| window.index);
    let mut swaps = Vec::new();
    for position in 0..wanted.len() {
        if there[position].id == wanted[position].id {
            continue;
        }
        let Some(from) = there.iter().position(|w| w.id == wanted[position].id) else {
            continue;
        };
        swaps.push(Swap {
            wanted: wanted[position].id.clone(),
            there: there[position].id.clone(),
        });
        there.swap(position, from);
    }
    swaps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declare::resolve;

    const NODE: &str = r#"
schema = "stratum-sessions/1"
[[sessions.tabs]]
slug = "mon"
name = "Mon"
command = ["top"]
on_exit = "restart"
[[sessions.tabs]]
slug = "one"
[[sessions.tabs]]
slug = "two"
"#;

    fn declaration(member: Option<&str>) -> Declaration {
        let resolved = resolve(NODE, member).expect("valid node");
        assert_eq!(resolved.member_error, None, "member accepted");
        resolved.declaration
    }

    fn window(declaration: &Declaration, slug: &str, index: u32) -> Window {
        let tab = declaration.tab(slug).expect("declared");
        Window {
            id: format!("@{index}"),
            index,
            name: tab.name.clone(),
            active: false,
            slug: Some(slug.to_owned()),
            fingerprint: Some(tab.fingerprint()),
            panes: vec![Pane {
                id: format!("%{index}"),
                dead: false,
                status: None,
                active: true,
                command: "sh".to_owned(),
            }],
        }
    }

    fn adhoc(index: u32) -> Window {
        Window {
            id: format!("@{index}"),
            index,
            name: "scratch".to_owned(),
            active: false,
            slug: None,
            fingerprint: None,
            panes: vec![Pane {
                id: format!("%{index}"),
                dead: false,
                status: None,
                active: true,
                command: "vim".to_owned(),
            }],
        }
    }

    fn observed(windows: Vec<Window>) -> Observed {
        let seeded = windows.iter().filter_map(|w| w.slug.clone()).collect();
        Observed { windows, seeded }
    }

    #[test]
    fn t8_no_session_creates_every_tab_in_order() {
        let d = declaration(None);
        let plan = steps(&d, None, Reopen::No);
        assert_eq!(
            plan,
            [
                Step::NewSession { slug: "mon".into() },
                Step::NewWindow {
                    slug: "one".into(),
                    index: 1
                },
                Step::NewWindow {
                    slug: "two".into(),
                    index: 2
                },
            ],
            "session, then windows at their positions"
        );
    }

    #[test]
    fn t9_a_session_that_matches_yields_no_step_and_no_drift() {
        let d = declaration(None);
        let o = observed(vec![
            window(&d, "mon", 0),
            window(&d, "one", 1),
            window(&d, "two", 2),
        ]);
        assert_eq!(steps(&d, Some(&o), Reopen::No), [], "nothing to start");
        assert_eq!(steps(&d, Some(&o), Reopen::Yes), [], "nothing to reopen");
        assert_eq!(drift(&d, &o), [], "no drift");
        assert_eq!(reorder(&d, &o), [], "nothing to move");
    }

    #[test]
    fn t10_a_running_tab_is_never_restarted_when_its_declaration_changes() {
        let before = declaration(None);
        let o = observed(vec![
            window(&before, "mon", 0),
            window(&before, "one", 1),
            window(&before, "two", 2),
        ]);
        let after = declaration(Some(
            "schema = \"stratum-sessions/1\"\n[[sessions.tabs]]\nslug = \"one\"\nenabled = false\n",
        ));
        let mut changed = after;
        changed.tabs[0].command = Some(vec!["htop".into()]);
        assert_eq!(
            steps(&changed, Some(&o), Reopen::Yes),
            [],
            "no step for a running tab"
        );
        let found = drift(&changed, &o);
        let kinds: Vec<(DriftKind, Option<&str>)> =
            found.iter().map(|d| (d.kind, d.slug.as_deref())).collect();
        assert_eq!(
            kinds,
            [
                (DriftKind::Changed, Some("mon")),
                (DriftKind::Undeclared, Some("one"))
            ],
            "the change and the disabled tab are reported"
        );
    }

    #[test]
    fn t11_an_exited_restart_tab_is_respawned_and_a_closed_leave_tab_is_left() {
        let d = declaration(None);
        let mut mon = window(&d, "mon", 0);
        mon.panes[0].dead = true;
        mon.panes[0].status = Some(1);
        let mut o = observed(vec![mon, window(&d, "two", 2)]);
        o.seeded.insert("one".into());
        assert_eq!(
            state(d.tab("one").expect("one"), Some(&o)),
            State::Closed,
            "one is closed"
        );
        assert_eq!(
            steps(&d, Some(&o), Reopen::No),
            [Step::Respawn {
                slug: "mon".into(),
                pane: "%0".into()
            }],
            "restart tab respawned, closed tab left"
        );
        assert_eq!(
            steps(&d, Some(&o), Reopen::Yes),
            [
                Step::Respawn {
                    slug: "mon".into(),
                    pane: "%0".into()
                },
                Step::NewWindow {
                    slug: "one".into(),
                    index: 1
                },
            ],
            "--reopen brings the closed tab back at its free position"
        );
        let closed: Vec<DriftKind> = drift(&d, &o).iter().map(|d| d.kind).collect();
        assert_eq!(closed, [DriftKind::Closed], "the closed tab is reported");
    }

    #[test]
    fn t11_a_split_tab_counts_as_running_while_any_pane_is() {
        let d = declaration(None);
        let mut mon = window(&d, "mon", 0);
        mon.panes[0].dead = true;
        mon.panes.push(Pane {
            id: "%9".into(),
            dead: false,
            status: None,
            active: true,
            command: "vim".into(),
        });
        let o = observed(vec![mon, window(&d, "one", 1), window(&d, "two", 2)]);
        assert_eq!(
            steps(&d, Some(&o), Reopen::Yes),
            [],
            "a live pane protects the tab"
        );
    }

    #[test]
    fn t12_a_missing_tab_takes_its_position_when_free_and_the_end_when_not() {
        let d = declaration(None);
        let o = observed(vec![window(&d, "mon", 0), adhoc(1), adhoc(5)]);
        assert_eq!(
            steps(&d, Some(&o), Reopen::No),
            [
                Step::NewWindow {
                    slug: "one".into(),
                    index: 6
                },
                Step::NewWindow {
                    slug: "two".into(),
                    index: 2
                },
            ],
            "index 1 is taken by the member's window, so `one` goes to the end"
        );
    }

    #[test]
    fn t13_order_drift_is_reported_and_reorder_swaps_only_declared_tabs() {
        let d = declaration(Some(
            "schema = \"stratum-sessions/1\"\n[[sessions.tabs]]\nslug = \"two\"\norder = 1\n",
        ));
        // Declared: two, mon, one. Open: mon@0, one@1, scratch@2, two@3.
        let o = observed(vec![
            window(&d, "mon", 0),
            window(&d, "one", 1),
            adhoc(2),
            window(&d, "two", 3),
        ]);
        let order: Vec<Drift> = drift(&d, &o)
            .into_iter()
            .filter(|x| x.kind == DriftKind::Order)
            .collect();
        assert_eq!(order.len(), 1, "one order drift");
        assert!(
            order[0]
                .detail
                .contains("open as mon, one, two; declared as two, mon, one"),
            "{}",
            order[0].detail
        );
        let swaps = reorder(&d, &o);
        assert_eq!(
            swaps,
            [
                Swap {
                    wanted: "@3".into(),
                    there: "@0".into()
                },
                Swap {
                    wanted: "@0".into(),
                    there: "@1".into()
                },
            ],
            "two swaps among indexes 0, 1 and 3; the member's window at 2 is not named"
        );
    }

    #[test]
    fn t14_a_renamed_or_duplicated_tab_is_reported_and_left() {
        let d = declaration(None);
        let mut one = window(&d, "one", 1);
        one.name = "mine\u{7}".into();
        let mut copy = window(&d, "one", 4);
        copy.id = "@4".into();
        let o = observed(vec![window(&d, "mon", 0), one, window(&d, "two", 2), copy]);
        assert_eq!(steps(&d, Some(&o), Reopen::Yes), [], "nothing started");
        let found = drift(&d, &o);
        let kinds: Vec<DriftKind> = found.iter().map(|d| d.kind).collect();
        assert_eq!(
            kinds,
            [DriftKind::Renamed, DriftKind::Duplicate],
            "renamed, then duplicate"
        );
        assert!(
            found[0].detail.contains("`mine?`"),
            "control character shown as ?: {}",
            found[0].detail
        );
    }
}
