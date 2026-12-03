//! A tool as a list of steps, each wanting picks, shared by the editors.
//!
//! An editor describes its steps through [`Steps`]; filling them from a list
//! of picks, deciding whether the wizard is ready or finished, what to ask
//! for, and stepping back are written once here. The plan is
//! [documentation/tool-wizards.md](../../documentation/tool-wizards.md).

/// One editor's steps for one wizard.
pub trait Steps {
    type Pick: Clone + PartialEq;

    fn count(&self) -> usize;
    /// Whether `has` is enough for step `step` to build from.
    fn answered(&self, step: usize, has: &[Self::Pick]) -> bool;
    /// Whether another pick may still go into step `step`.
    fn open(&self, step: usize, has: &[Self::Pick]) -> bool;
    /// Whether an answered step `step` waits to be told it is done, since
    /// another pick is likely. Narrower than [`Steps::open`] where a step is
    /// complete as it stands but may still be grown.
    fn waits(&self, step: usize, has: &[Self::Pick]) -> bool {
        self.open(step, has)
    }
    /// Whether `pick` may join step `step`, given what every step holds.
    fn fits(&self, step: usize, pick: &Self::Pick, filled: &Filled<Self::Pick>) -> bool;
    /// Whether some pick could go in both `earlier` and `later`, so that while
    /// `earlier` is open it takes the picks `later` asks for.
    fn competes(&self, earlier: usize, later: usize) -> bool;
}

/// Each step's picks, in step order, and which steps were moved on from.
#[derive(Clone, Debug, PartialEq)]
pub struct Filled<P> {
    pub has: Vec<Vec<P>>,
    /// Closed by moving on: no more picks go in, open or not.
    pub closed: Vec<bool>,
}

impl<P> Filled<P> {
    fn empty(count: usize) -> Self {
        Filled { has: (0..count).map(|_| Vec::new()).collect(), closed: vec![false; count] }
    }

    pub fn picks(&self) -> impl Iterator<Item = &P> {
        self.has.iter().flatten()
    }

    fn last_held(&self) -> Option<usize> {
        self.has.iter().rposition(|has| !has.is_empty())
    }

    /// Moving on closes every step up to the last one holding a pick.
    fn move_on(&mut self) {
        if let Some(last) = self.last_held() {
            self.closed[..=last].fill(true);
        }
    }
}

fn takes<S: Steps>(steps: &S, filled: &Filled<S::Pick>, step: usize, pick: &S::Pick) -> bool {
    !filled.closed[step] && steps.open(step, &filled.has[step]) && steps.fits(step, pick, filled)
}

/// What a wizard keeps beside its picks.
#[derive(Clone, Debug, PartialEq)]
pub struct Marks<P> {
    /// See [`move_on`].
    pub moved_on: Vec<P>,
    /// Picks fixed to a step, which they go into while it takes them.
    pub pinned: Vec<(P, usize)>,
    /// The step jumped to, which the next pick goes into; see [`jump`].
    pub focus: Option<usize>,
    /// For Escape to take back, oldest first.
    pub jumps: Vec<Jump<P>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Jump<P> {
    /// The focus before it.
    pub from: Option<usize>,
    /// The picks before it, to tell whether any were made since.
    pub before: Vec<P>,
}

impl<P> Default for Marks<P> {
    fn default() -> Self {
        Marks { moved_on: Vec::new(), pinned: Vec::new(), focus: None, jumps: Vec::new() }
    }
}

impl<P: PartialEq> Marks<P> {
    /// Drops marks on picks no longer made.
    pub fn keep_only(&mut self, picks: &[P]) {
        self.moved_on.retain(|marker| picks.contains(marker));
        self.pinned.retain(|(pick, _)| picks.contains(pick));
    }
}

/// Each pick, in order, into the first open step it fits. A pick that fits
/// nowhere is dropped, so a selection made for something else does not stop a
/// wizard starting. `moved_on` are the picks after which the wizard was moved
/// on to the next step ([`move_on`]).
pub fn fill<S: Steps>(steps: &S, picks: &[S::Pick], moved_on: &[S::Pick]) -> Filled<S::Pick> {
    fill_pinned(steps, picks, moved_on, &[])
}

/// [`fill`], honoring [`Marks`].
pub fn fill_marked<S: Steps>(steps: &S, picks: &[S::Pick], marks: &Marks<S::Pick>) -> Filled<S::Pick> {
    fill_pinned(steps, picks, &marks.moved_on, &marks.pinned)
}

/// A pinned pick goes into its step, closed or not, while that step takes it.
fn fill_pinned<S: Steps>(steps: &S, picks: &[S::Pick], moved_on: &[S::Pick], pinned: &[(S::Pick, usize)]) -> Filled<S::Pick> {
    let mut filled = Filled::empty(steps.count());
    for pick in picks {
        let pin = pinned
            .iter()
            .find(|(pinned, _)| pinned == pick)
            .map(|(_, at)| *at)
            .filter(|&at| at < steps.count() && steps.open(at, &filled.has[at]) && steps.fits(at, pick, &filled));
        let Some(at) = pin.or_else(|| (0..steps.count()).find(|&i| takes(steps, &filled, i, pick))) else { continue };
        filled.has[at].push(pick.clone());
        if moved_on.contains(pick) {
            filled.move_on();
        }
    }
    filled
}

/// Fills from a selection made before the wizard started, and says where it
/// moved on. A step that is answered yields a pick to a later step that is
/// not and would take it, so bodies A, B and C fed to a target step and a
/// tools step give A as the target and B and C as the tools.
pub fn seed<S: Steps>(steps: &S, picks: &[S::Pick]) -> (Filled<S::Pick>, Vec<S::Pick>) {
    let mut filled = Filled::empty(steps.count());
    let mut moved_on = Vec::new();
    let mut last: Option<S::Pick> = None;
    for pick in picks {
        let Some(mut at) = (0..steps.count()).find(|&i| takes(steps, &filled, i, pick)) else { continue };
        if steps.answered(at, &filled.has[at])
            && let Some(later) = (at + 1..steps.count())
                .find(|&j| !steps.answered(j, &filled.has[j]) && takes(steps, &filled, j, pick))
            // Moving on closes up to the last step holding a pick, which must
            // stop short of `later`, or filling again would not reach it.
            && filled.last_held().is_none_or(|held| held < later)
            && let Some(last) = last.clone()
        {
            filled.move_on();
            moved_on.push(last);
            at = later;
        }
        filled.has[at].push(pick.clone());
        last = Some(pick.clone());
    }
    (filled, moved_on)
}

/// Every step answered, so confirming builds.
pub fn is_ready<S: Steps>(steps: &S, filled: &Filled<S::Pick>) -> bool {
    (0..steps.count()).all(|i| steps.answered(i, &filled.has[i]))
}

/// Ready, and the last step does not wait for more. An earlier step that is
/// still open was moved past by a pick that went into a later one.
pub fn is_finished<S: Steps>(steps: &S, filled: &Filled<S::Pick>) -> bool {
    let last_waits = steps.count().checked_sub(1).is_some_and(|last| steps.waits(last, &filled.has[last]));
    is_ready(steps, filled) && !last_waits
}

/// The first step not answered, which is the one under way; `None` once all
/// are.
pub fn under_way<S: Steps>(steps: &S, filled: &Filled<S::Pick>) -> Option<usize> {
    (0..steps.count()).find(|&i| !steps.answered(i, &filled.has[i]))
}

/// The step the next pick goes to, whose prompt is shown: the step under way,
/// unless an earlier one still open would take the same picks first.
pub fn asking<S: Steps>(steps: &S, filled: &Filled<S::Pick>) -> Option<usize> {
    let under_way = under_way(steps, filled)?;
    match filled.last_held() {
        Some(last) if can_move_on(steps, filled) && steps.competes(last, under_way) => Some(last),
        _ => Some(under_way),
    }
}

/// Whether Enter or Next would move on. A full step moves on by itself.
pub fn can_move_on<S: Steps>(steps: &S, filled: &Filled<S::Pick>) -> bool {
    let (Some(under_way), Some(last)) = (under_way(steps, filled), filled.last_held()) else { return false };
    last < under_way && !filled.closed[last] && steps.open(last, &filled.has[last])
}

/// Moves on after the last pick, so the next goes to a later step.
pub fn move_on<S: Steps>(steps: &S, picks: &[S::Pick], moved_on: &mut Vec<S::Pick>) {
    let filled = fill(steps, picks, moved_on);
    // The last pick a step holds: a marker on a dropped pick would close nothing.
    if can_move_on(steps, &filled)
        && let Some(last) = picks.iter().rev().find(|pick| filled.picks().any(|held| held == *pick))
    {
        moved_on.push(last.clone());
    }
}

pub fn can_jump<S: Steps>(steps: &S, filled: &Filled<S::Pick>, to: usize) -> bool {
    to < steps.count() && (0..to).all(|i| steps.answered(i, &filled.has[i])) && steps.open(to, &filled.has[to])
}

fn next_jump<S: Steps>(steps: &S, filled: &Filled<S::Pick>, focus: usize) -> Option<usize> {
    (focus + 1..steps.count()).find(|&to| can_jump(steps, filled, to))
}

fn pin_where_they_stand<P: Clone + PartialEq>(filled: &Filled<P>, marks: &mut Marks<P>) {
    for (step, has) in filled.has.iter().enumerate() {
        for pick in has {
            if !marks.pinned.iter().any(|(pinned, _)| pinned == pick) {
                marks.pinned.push((pick.clone(), step));
            }
        }
    }
}

/// Makes `to` the step the next picks go into, if [`can_jump`] allows it.
pub fn jump<S: Steps>(steps: &S, picks: &[S::Pick], marks: &mut Marks<S::Pick>, to: usize) -> bool {
    let filled = fill_marked(steps, picks, marks);
    if !can_jump(steps, &filled, to) {
        return false;
    }
    // Every pick is pinned where it stands now, so a later step's picks do
    // not move into a step the jump reopens.
    pin_where_they_stand(&filled, marks);
    marks.jumps.push(Jump { from: marks.focus, before: picks.to_vec() });
    marks.focus = Some(to);
    true
}

/// Records where a new pick went: into the step jumped to, if there is one.
pub fn picked<P: Clone + PartialEq>(marks: &mut Marks<P>, pick: &P) {
    if let Some(focus) = marks.focus
        && !marks.pinned.iter().any(|(pinned, _)| pinned == pick)
    {
        marks.pinned.push((pick.clone(), focus));
    }
}

/// [`asking`], with a step jumped to asked first.
pub fn asking_marked<S: Steps>(steps: &S, filled: &Filled<S::Pick>, marks: &Marks<S::Pick>) -> Option<usize> {
    marks.focus.filter(|&focus| focus < steps.count()).or_else(|| asking(steps, filled))
}

/// [`can_move_on`], or from a step jumped to, whether a later step can be
/// jumped to.
pub fn can_move_on_marked<S: Steps>(steps: &S, filled: &Filled<S::Pick>, marks: &Marks<S::Pick>) -> bool {
    match marks.focus {
        Some(focus) => next_jump(steps, filled, focus).is_some(),
        None => can_move_on(steps, filled),
    }
}

/// [`move_on`], or from a step jumped to, a jump to the next that takes picks.
pub fn move_on_marked<S: Steps>(steps: &S, picks: &[S::Pick], marks: &mut Marks<S::Pick>) {
    match marks.focus {
        Some(focus) => {
            if let Some(to) = next_jump(steps, &fill_marked(steps, picks, marks), focus) {
                jump(steps, picks, marks, to);
            }
        }
        None => move_on(steps, picks, &mut marks.moved_on),
    }
}

/// Drops the focus once its step takes no more, or a step before it is no
/// longer answered, so the picks after go where they would have.
pub fn settle<S: Steps>(steps: &S, picks: &[S::Pick], marks: &mut Marks<S::Pick>) {
    marks.keep_only(picks);
    let Some(focus) = marks.focus else { return };
    let filled = fill_marked(steps, picks, marks);
    if !can_jump(steps, &filled, focus) {
        marks.focus = None;
        marks.jumps.clear();
    }
}

/// Whether clicking `candidate` would do anything: unpick it, or fill a step.
pub fn accepts<S: Steps>(steps: &S, picks: &[S::Pick], moved_on: &[S::Pick], candidate: &S::Pick) -> bool {
    accepts_marked(steps, picks, &Marks { moved_on: moved_on.to_vec(), ..Marks::default() }, candidate)
}

/// [`accepts`], honoring [`Marks`]: with a step jumped to, only what that
/// step takes.
pub fn accepts_marked<S: Steps>(steps: &S, picks: &[S::Pick], marks: &Marks<S::Pick>, candidate: &S::Pick) -> bool {
    if picks.contains(candidate) {
        return true;
    }
    let mut with = picks.to_vec();
    with.push(candidate.clone());
    let mut marks = marks.clone();
    picked(&mut marks, candidate);
    let filled = fill_marked(steps, &with, &marks);
    match marks.focus {
        Some(focus) => filled.has.get(focus).is_some_and(|has| has.contains(candidate)),
        None => filled.picks().any(|pick| pick == candidate),
    }
}

/// What Escape does to a wizard.
#[derive(Clone, Debug, PartialEq)]
pub enum Back<P> {
    /// The last pick, in pick order, was taken back.
    Took(P),
    /// Moving on was taken back, so that step is open again.
    Reopened,
    /// A jump was taken back, so the picks go where they did before it.
    Unjumped,
    /// Nothing was picked, so the wizard is left.
    Exit,
}

/// Takes back the last thing done: moving on, or else the last pick,
/// wherever it went. With nothing picked, the wizard exits. Markers in
/// `moved_on` whose pick is gone are dropped.
pub fn back<P: PartialEq>(picks: &mut Vec<P>, moved_on: &mut Vec<P>) -> Back<P> {
    moved_on.retain(|marker| picks.contains(marker));
    if picks.last().is_some() && moved_on.last() == picks.last() {
        moved_on.pop();
        return Back::Reopened;
    }
    match picks.pop() {
        Some(pick) => {
            moved_on.retain(|marker| picks.contains(marker));
            Back::Took(pick)
        }
        None => Back::Exit,
    }
}

/// Escape: [`back`] until the steps hold something different, so a pick that
/// no step holds, or one already removed, costs no press.
/// A jump with no pick made since is the last thing done, so it goes first.
pub fn step_back<S: Steps>(steps: &S, picks: &mut Vec<S::Pick>, marks: &mut Marks<S::Pick>) -> Back<S::Pick> {
    if let Some(last) = marks.jumps.last()
        && picks.iter().all(|pick| last.before.contains(pick))
    {
        marks.focus = last.from;
        marks.jumps.pop();
        return Back::Unjumped;
    }
    let before = fill_marked(steps, picks, marks);
    loop {
        let back = back(picks, &mut marks.moved_on);
        marks.keep_only(picks);
        if back == Back::Exit || fill_marked(steps, picks, marks) != before {
            return back;
        }
    }
}

/// Takes `pick` out from wherever it is. Where it closed its step, the pick
/// before it in that step closes it instead. Every other pick is pinned where
/// it is, so a step left empty does not take the picks of later steps.
pub fn remove<S: Steps>(steps: &S, picks: &mut Vec<S::Pick>, marks: &mut Marks<S::Pick>, pick: &S::Pick) {
    let filled = fill_marked(steps, picks, marks);
    let Some(at) = picks.iter().position(|p| p == pick) else { return };
    picks.remove(at);
    pin_where_they_stand(&filled, marks);
    marks.pinned.retain(|(pinned, _)| pinned != pick);
    let Some(marker) = marks.moved_on.iter().position(|marker| marker == pick) else { return };
    let before = filled.has.iter().find(|has| has.contains(pick)).and_then(|has| {
        let index = has.iter().position(|p| p == pick)?;
        index.checked_sub(1).map(|i| has[i].clone())
    });
    match before {
        Some(before) => marks.moved_on[marker] = before,
        None => {
            marks.moved_on.remove(marker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Even numbers then odd ones: one of each, then any number of odd ones.
    struct EvenThenOdds;

    impl Steps for EvenThenOdds {
        type Pick = u32;
        fn count(&self) -> usize {
            2
        }
        fn answered(&self, _: usize, has: &[u32]) -> bool {
            !has.is_empty()
        }
        fn open(&self, step: usize, has: &[u32]) -> bool {
            step == 1 || has.is_empty()
        }
        fn fits(&self, step: usize, pick: &u32, filled: &Filled<u32>) -> bool {
            pick % 2 == step as u32 && !filled.picks().any(|p| p == pick)
        }
        fn competes(&self, _: usize, _: usize) -> bool {
            false
        }
    }

    /// Two lists of any numbers but 9, each wanting one at least.
    struct TwoLists;

    impl Steps for TwoLists {
        type Pick = u32;
        fn count(&self) -> usize {
            2
        }
        fn answered(&self, _: usize, has: &[u32]) -> bool {
            !has.is_empty()
        }
        fn open(&self, _: usize, _: &[u32]) -> bool {
            true
        }
        fn fits(&self, _: usize, pick: &u32, filled: &Filled<u32>) -> bool {
            *pick != 9 && !filled.picks().any(|p| p == pick)
        }
        fn competes(&self, _: usize, _: usize) -> bool {
            true
        }
    }

    #[test]
    fn picks_go_to_the_first_open_step_they_fit_and_the_rest_are_dropped() {
        let filled = fill(&EvenThenOdds, &[3, 2, 4, 5, 3], &[]);
        assert_eq!(filled.has, vec![vec![2], vec![3, 5]]);
        assert!(is_ready(&EvenThenOdds, &filled));
        assert!(!is_finished(&EvenThenOdds, &filled), "the last step takes any number");
        assert_eq!(under_way(&EvenThenOdds, &fill(&EvenThenOdds, &[3], &[])), Some(0));
    }

    #[test]
    fn escape_takes_picks_back_one_at_a_time_then_exits() {
        let mut picks = vec![2, 3, 5];
        let mut moved_on = vec![];
        assert_eq!(back(&mut picks, &mut moved_on), Back::Took(5));
        assert_eq!(back(&mut picks, &mut moved_on), Back::Took(3));
        assert_eq!(fill(&EvenThenOdds, &picks, &moved_on).has, vec![vec![2], vec![]]);
        assert_eq!(back(&mut picks, &mut moved_on), Back::Took(2));
        assert_eq!(back(&mut picks, &mut moved_on), Back::Exit);
    }

    #[test]
    fn unpicking_is_always_accepted() {
        assert!(accepts(&EvenThenOdds, &[2], &[], &2));
        assert!(!accepts(&EvenThenOdds, &[2], &[], &4), "the even step is full");
        assert!(accepts(&EvenThenOdds, &[2], &[], &7));
    }

    #[test]
    fn a_selection_of_three_into_two_lists_fills_one_then_two() {
        let (filled, moved_on) = seed(&TwoLists, &[1, 2, 3]);
        assert_eq!(filled.has, vec![vec![1], vec![2, 3]]);
        assert_eq!(fill(&TwoLists, &[1, 2, 3], &moved_on), filled, "filling again with the marker agrees");
    }

    #[test]
    fn moving_on_sends_the_next_pick_to_the_next_step() {
        let mut moved_on = vec![];
        assert!(!can_move_on(&TwoLists, &fill(&TwoLists, &[], &moved_on)), "nothing to move on from");
        assert!(can_move_on(&TwoLists, &fill(&TwoLists, &[1, 2], &moved_on)));
        move_on(&TwoLists, &[1, 2], &mut moved_on);
        assert_eq!(fill(&TwoLists, &[1, 2, 3], &moved_on).has, vec![vec![1, 2], vec![3]]);
        assert!(!can_move_on(&TwoLists, &fill(&TwoLists, &[1, 2, 3], &moved_on)), "the last step has nowhere to move on to");
        assert!(!can_move_on(&EvenThenOdds, &fill(&EvenThenOdds, &[2], &[])), "a full step moves on by itself");
    }

    #[test]
    fn escape_after_a_steps_first_pick_then_reopens_the_step_before() {
        let mut picks = vec![1, 2, 3];
        let mut moved_on = vec![2];
        assert_eq!(back(&mut picks, &mut moved_on), Back::Took(3));
        assert_eq!(back(&mut picks, &mut moved_on), Back::Reopened);
        assert_eq!(fill(&TwoLists, &[1, 2, 3], &moved_on).has, vec![vec![1, 2, 3], vec![]]);
        assert_eq!(back(&mut picks, &mut moved_on), Back::Took(2));
    }

    #[test]
    fn the_prompt_names_the_step_the_next_pick_goes_to() {
        let mut moved_on = vec![];
        assert_eq!(asking(&TwoLists, &fill(&TwoLists, &[], &moved_on)), Some(0));
        assert_eq!(under_way(&TwoLists, &fill(&TwoLists, &[1], &moved_on)), Some(1));
        assert_eq!(asking(&TwoLists, &fill(&TwoLists, &[1], &moved_on)), Some(0), "the first list still takes the next pick");
        move_on(&TwoLists, &[1], &mut moved_on);
        assert_eq!(asking(&TwoLists, &fill(&TwoLists, &[1], &moved_on)), Some(1), "moved on, so the second list is asked for");
        assert_eq!(asking(&EvenThenOdds, &fill(&EvenThenOdds, &[2], &[])), Some(1), "an odd pick cannot go in the even step");
    }

    #[test]
    fn escape_skips_picks_no_step_holds() {
        let mut picks = vec![2, 3, 8, 4];
        let mut marks = Marks::default();
        assert_eq!(step_back(&EvenThenOdds, &mut picks, &mut marks), Back::Took(3));
        assert_eq!(picks, vec![2], "8 and 4 fit nowhere, so they went with the 3");
        assert_eq!(step_back(&EvenThenOdds, &mut picks, &mut marks), Back::Took(2));
        assert_eq!(step_back(&EvenThenOdds, &mut picks, &mut marks), Back::Exit);
    }

    #[test]
    fn removing_a_steps_last_pick_keeps_later_picks_where_they_were() {
        let mut picks = vec![1, 2, 3];
        let mut marks = Marks { moved_on: vec![2], ..Marks::default() };
        remove(&TwoLists, &mut picks, &mut marks, &2);
        assert_eq!(fill_marked(&TwoLists, &picks, &marks).has, vec![vec![1], vec![3]]);
        remove(&TwoLists, &mut picks, &mut marks, &1);
        assert!(marks.moved_on.is_empty());
        assert_eq!(fill_marked(&TwoLists, &picks, &marks).has, vec![vec![], vec![3]], "the 3 stays in the second list");
        assert_eq!(step_back(&TwoLists, &mut picks, &mut marks), Back::Took(3));
    }

    #[test]
    fn escape_takes_back_a_jump_after_the_picks_made_since() {
        let mut picks = vec![1, 2];
        let mut marks = Marks { moved_on: vec![1], ..Marks::default() };
        assert!(jump(&TwoLists, &picks, &mut marks, 0));
        picks.push(3);
        picked(&mut marks, &3);
        assert_eq!(step_back(&TwoLists, &mut picks, &mut marks), Back::Took(3));
        assert_eq!(marks.focus, Some(0), "the pick goes first");
        assert_eq!(step_back(&TwoLists, &mut picks, &mut marks), Back::Unjumped);
        assert_eq!(marks.focus, None);
        assert_eq!(picks, vec![1, 2], "no pick went with the jump");
    }

    #[test]
    fn no_jump_to_a_full_step() {
        let marks = &mut Marks::default();
        assert!(!jump(&EvenThenOdds, &[2, 3], marks, 0), "the even step takes one");
        assert!(jump(&EvenThenOdds, &[2, 3], marks, 1));
    }

    #[test]
    fn jumping_back_sends_new_picks_there_and_keeps_later_steps_whole() {
        let mut picks = vec![1, 2];
        let mut marks = Marks { moved_on: vec![1], ..Marks::default() };
        assert_eq!(fill_marked(&TwoLists, &picks, &marks).has, vec![vec![1], vec![2]]);
        assert!(jump(&TwoLists, &picks, &mut marks, 0));
        assert_eq!(asking_marked(&TwoLists, &fill_marked(&TwoLists, &picks, &marks), &marks), Some(0));
        assert!(accepts_marked(&TwoLists, &picks, &marks, &3));
        picks.push(3);
        picked(&mut marks, &3);
        assert_eq!(fill_marked(&TwoLists, &picks, &marks).has, vec![vec![1, 3], vec![2]]);
        move_on_marked(&TwoLists, &picks, &mut marks);
        picks.push(4);
        picked(&mut marks, &4);
        assert_eq!(fill_marked(&TwoLists, &picks, &marks).has, vec![vec![1, 3], vec![2, 4]], "Next went on to the second list");
    }

    #[test]
    fn no_jump_past_a_step_not_answered() {
        let marks = &mut Marks::default();
        assert!(!jump(&TwoLists, &[], marks, 1), "the first list is empty");
        assert!(jump(&TwoLists, &[], marks, 0));
        assert!(jump(&TwoLists, &[1], marks, 1));
    }

    #[test]
    fn moving_on_marks_the_last_pick_a_step_holds() {
        let mut moved_on = vec![];
        move_on(&EvenThenOdds, &[1, 3, 2], &mut moved_on);
        assert!(moved_on.is_empty(), "the even step is full, so there is no moving on");
        move_on(&TwoLists, &[1, 9], &mut moved_on);
        assert_eq!(moved_on, vec![1], "9 fits nowhere, so the marker is the pick before it");
    }
}
