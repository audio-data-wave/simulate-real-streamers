# PR REVIEW OUTPUT FORMAT

## File references (rules only, do not print this section)

Every file reference, in any section, MUST use the full path relative to the repository root,
followed by the line number: `[<path/from/repo/root>:<line>]`.

- Never shorten a path to its file name, even if that name is unique or was already mentioned.
- Never use absolute paths, a leading `./`, `...` abbreviations, or paths relative to a subfolder.
- For a range of lines, use `<path>:<start>-<end>`.
- Correct: `[services/example/src/main.rs:42]`
- Wrong: `[main.rs:42]`, `[src/main.rs:42]`, `[.../src/main.rs:42]`,
  `[/home/user/repo/services/example/src/main.rs:42]`

---

Provide your feedback using exact structure below. Do not add fluff or conversational openers.

## 🎯 PR Review Verdict
**Status:** [ APPROVED | CHANGES REQUESTED ]
*(Select "CHANGES REQUESTED" ONLY if at least one "Must-Fix Blocker" exists below. Otherwise, select
"APPROVED".)*

---

## 🛑 Must-Fix Blockers (Max 5 items)
*List only issues that directly cause functional bugs, security vulnerabilities, or broken
acceptance criteria.*

- **[<path/from/repo/root>:<line>] Short Summary**
  - **Issue:** Why this breaks production or violates AC.
  - **Suggested Fix:** Direct, concrete solution or code snippet to fix it immediately.

*(If no critical blockers exist, write: "None. Ready for merge.")*

---

## 💡 Quick Advisory / Optional Notes (Max 3 items)
*Non-blocking suggestions, optional follow-ups, or minor code smell warnings. Explicitly marked as
optional so the author is not blocked.*

- **[<path/from/repo/root>:<line>]:** [1-sentence advice]
