use super::*;
use crate::runner::StepStatus;

pub fn view(s: &App, k: &'static Kit) -> El {
    let Some(c) = s.selected.as_ref().and_then(|key| s.composers.get(key)) else {
        return note(k, "Open a session to plan.");
    };
    let plan = &c.record.plan;
    let enabled = c.record.draft.plan;
    let mode_label = if enabled {
        "Exit Plan mode"
    } else {
        "Use Plan mode"
    };
    let mode =
        line()
            .child(title(k, "Next prompt").grow(1.))
            .child(submit(k, mode_label, move |s| {
                s.plan_draft(!enabled, false)
            }));
    let hint = "Plan mode is read only for one prompt. Revise and Implement prepare an editable draft. You choose when to send.";
    let mut body = col().w_full().gap(12.).child(mode).child(note(k, hint));
    if !plan.proposal.is_empty() {
        body = body.child(
            line()
                .child(title(k, "Proposal").grow(1.))
                .child(action(k, "Revise", |s| s.plan_draft(true, true)))
                .child(submit(k, "Implement", |s| s.plan_draft(false, true))),
        );
    }
    if !plan.steps.is_empty() {
        let mut checklist = card(k).child(title(k, plan.progress()));
        for (i, step) in plan.steps.iter().enumerate() {
            let label = match step.status {
                StepStatus::Pending => "To do",
                StepStatus::Working => "Doing",
                StepStatus::Done => "Done ✓",
            };
            checklist = checklist.child(
                line()
                    .child(action(k, label, move |s| s.edit_plan(Some(i))))
                    .child(note(k, &step.label).grow(1.)),
            );
        }
        body = body.child(checklist);
    }
    if !plan.proposal.is_empty() {
        body = body.child(
            card(k).child(
                text(&plan.proposal)
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .wrap_anywhere(),
            ),
        );
    }
    if !plan.empty() && !c.running() {
        body = body.child(action(k, "Dismiss plan", |s| s.edit_plan(None)));
    }
    body
}
