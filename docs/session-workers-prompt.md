# Prompt for the implementing agent

Copy the following into an agent working in the Interlinked repository.

```text
Implement the Session worker lifecycle in docs/session-workers-plan.md.
Read AGENTS.md and its linked project docs first. Check the current branch,
working tree, SDK pins and changes since the plan's baseline. Preserve
unrelated edits and build on any work already landed, especially Claude
background tracking and follow-ups introduced in 739806b.

The user-visible goal is that I can ask for a background review, receive
the parent's reply, keep working, switch Sessions, and get the review once.
With Background service enabled I can quit and reopen Interlinked during
the review. When work ends, a quick follow-up reuses the live process.
After idle release the next prompt resumes the same native Session.

Start with deterministic fake-CLI tests for a child finishing after its
parent. Check what the pinned Codex SDK actually delivers after the root
stream ends. Implement the plan in testable stages, through the desktop,
background service, direct host, SSH helper and paired phone. Reuse Claude
queries per Session. Prove independent routing, approvals, cancellation
and unload before sharing Codex app-servers. Keep Antigravity working.
Use the T3 Code references for behavior and adapt them to the Rust host.

Keep native writer guards and explicit approval handling. Preserve Session
IDs, Working directories, Profiles, permissions, browser grants and drafts.
Reconnect by following the saved job only. Never resend an uncertain prompt,
auto-answer a request or create a replacement Session on failure. Use
fixture homes only. Do not run real agents or alter real Harness history.

Carry the work through implementation, regression tests and updated docs.
Run the focused checks and all repository gates. Inspect changed goldens.
Report which scenarios passed, process reuse and release evidence, remaining
limitations, and any untested platforms. If an SDK limitation blocks one
feature, isolate it, finish the other stages and describe the precise gap.
```
