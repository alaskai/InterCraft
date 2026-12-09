# InterCraft UI/UX review

> [!info] Scope
> No screen was named, so this covers the main window, its dialogs and the pop-ups over the 3D view. The evidence is the headless test pictures from 2 December and the source code. The app was not run by hand, and the Brief and Sketch tabs were not reviewed in depth.
>
> Most findings were fixed afterwards in pull requests #47 to #49 and a follow-up. The Status column and the notes after each acceptance criterion record this. Everything else describes the app as it was before those fixes.

## First look as a newcomer

The blue part draws the eye first, then the toolbar. The most button-like things in the chat are `Copy command` (a side route) and `Settings`. The main task, typing a request, sits at the bottom with `Send` greyed out, and the reason is a long block of setup text at the top. After a click, toolbar toggles turn blue and a selected part highlights, which reads well.

## Findings

No critical findings.

| # | Severity | Behave or principle | Place | Finding | Fix | Status |
|---|---|---|---|---|---|---|
| F1 | High | Conceptual model, `action.confirm` | Review panel, Undo all | It also undoes your own edits made after the review started, and the panel does not say so (from the code, not tried) | End the review when you edit, or list what will be undone and ask | Fixed (#47). Your own edit now closes the review |
| F2 | High | Gulf of evaluation | Review outline | Added parts are not counted. If the model only adds parts, no panel appears, yet the review stays open and a later Undo all removes them (from the code, not tried) | Count and mark new parts | Fixed (#47). Every change is listed and new parts are tagged |
| F3 | High | `action.danger`, H3, H5 | Chat, New chat | One click deletes the saved chat and the model's context. No undo, and it sits beside Send | Keep a backup and offer Undo, and move it away from Send | Fixed (#47). The old chat is kept and can be brought back |
| F4 | High | `form.submitFailed`, `form.dirtyGuard` | Pin editor | A typed note is lost if saving fails (for example the 201st pin), and a right click on the view throws it away silently | Close only after a successful save. Ask before discarding | Fixed (#47). The note is kept rather than asked about |
| F5 | High | Figure and ground, proximity | View panels at 1000 × 640 | Print check, Fit check, Motion and the caption overlap each other and cover most of the model | Dock tool panels in one column, one open at a time on small windows | Fixed (#47). One column, one panel expanded in a narrow view |
| F6 | Medium | Mapping, H1, `status.error` | Status bar | It is the main feedback place, far from the action. Errors look like successes and the next message overwrites them. "Added … to the chat message" appears bottom left while the effect is on the right | Show errors at the object, in the error colour, until closed. Put an Undo button next to delete messages | Fixed (#48), except the "Added to the chat message" line, which stays in the status bar |
| F7 | Medium | `field.disabled`, H9 | Undo all, Rest on the floor, New chat | Greyed out with no visible reason. The "Wait for the reply" tip on Undo all never shows because it is set for enabled buttons only | Use `on_disabled_hover_text` and, for Undo all, a line of text | Fixed (#47, #48) |
| F8 | Medium | `form.submitFailed`, H9 | Chat errors | A red line with no way forward | Add Try again, which resends the message | Fixed (#48) |
| F9 | Medium | `status.tag`, WCAG 1.4.1 | Part list status dot | Built, failed and rebuilding differ by colour, with words only on hover | Write "failed" or "rebuilding" in the detail line | Partly (#49, plus a screen-reader label on the dot). "Built" is still the dot alone on screen |
| F10 | Medium | WCAG 1.4.3 | Hints, placeholders, detail lines | Grey text measures about 2.3 to 3.0:1 in both themes (estimated from screenshots). AA needs 4.5:1 | Raise `weak_text_color` once in each theme | Fixed for the theme colours (#49). Fixed colours over the 3D view were not checked |
| F11 | Medium | `page.empty`, H1, H2 | Empty project | The view is blank, Inspector and Timeline both say "Select a part to see its steps" when there are none, and the list says "Ask the LLM" | One sentence and a "Describe a part" button in the view | Fixed. The view says where to start with a "Describe a part" button, and the panels no longer ask for a selection |
| F12 | Medium | `dialog.busy` | Import STEP | Closing while parts are being separated abandons it without a word and leaves the files behind (from the code, not tried) | Ask first, then clean up and say so | Fixed differently (#48). The window can't be closed while separating, because the worker can't stop halfway |
| F13 | Medium | WCAG 2.1.2, `dialog.open` | Rename and Move window | The name field takes focus back whenever it loses it, so Tab probably cannot reach the buttons (from the code, not tried) | Focus once, when the window opens | Fixed (#49) |
| F14 | Medium | H3, `dialog.close` | All dialogs and the pin editor | No dialog closes on Escape, and the pin note box does not take focus | Escape closes and returns focus. Focus the first field | Partly (#49). Escape closes dialogs and the pin box takes focus. Focus does not return to the opening button |
| F15 | Medium | H10, H7, signifier | Whole app | No help or shortcut list. Alt + click, the right-click menu, Shift and Ctrl drag are only in the README | A Help menu with controls, and a one-time hint over the view | Fixed. A Help menu (F1) lists the controls |
| F16 | Medium | `action.undo`, mapping | Pins | Delete is immediate with no undo. Pins on the far side show through the model. There is no pin list and no keyboard way in | Offer Undo, fade hidden pins, list pins in the Parts panel | Fixed (#48) |
| F17 | Low | Conceptual model | Right-click "Ask about this" | It only adds a reference to the message | Rename to "Add to chat message" | Fixed. Now "Add to chat message" |
| F18 | Low | H4, stutter | Toolbar | "Fit" (zoom) sits near "Fit check" (clashes) | "Zoom to fit" and "Clash check" | Partly. "Fit" is now "Zoom to fit". "Fit check" keeps the name the tool has |
| F19 | Low | H2, H8 | Default view | "Geometry worker ready (build123d 0.13.0)", "effort high", "RodBracket/040_fillet.py", "Valid solid", "Build time", "Ortho" | Hide in the Simple layout or use plain words | Partly. The status bar says "Ready", and the Simple layout and Beginner level hide the counts, timings and effort. The advanced layout still shows them |
| F20 | Low | H8 | First chat help | Three setup routes and MCP terms at once | Show one route with a button, fold the rest | Fixed. One route and a button, the rest folded under "Other ways to connect" |
| F21 | Low | `tab.overflow` | Timeline | The "Latest" card is cut off at 1400 px with no sign that it scrolls | Pin "Latest" outside the scroll area | Fixed. "Latest" stays at the right edge |
| F22 | Low | Visible label | Chat box | The only label is a placeholder that vanishes | Keep a short label or hint under the box | Fixed (#49). A hint line above the box |
| F23 | Low | `action.primary` | New project, Import | "Create" and "One part" | "Create project", "Import as one part" | Fixed. "Create project" and "Import as one part" |
| F24 | Low | Proximity | Settings | The key status line sits between Effort and the API key label | Put it under the key field | Fixed |

## What already works well

- Deleting a part or step can be undone, and the message says how. Deleting a group names the count.
- The import window lists the bodies, explains both choices and shows progress ("Separating the parts: x of y").
- Question cards show your answer on the card itself.
- Errors in the Rename and New project windows stay inside the window with your input kept.
- The first-run choice uses plain words and says it can be changed.
- The review outline shows the old shape right on the model.
- While a reply runs, the chat says what it is doing and for how long.

## Containers and required states

| Container | Loading | Empty | Ready | Error or warning |
|---|---|---|---|---|
| Parts list | Grey dot only | Text, no action | Good | Red dot only (F9) |
| 3D view | Status bar spinner only | Blank (F11) | Good | Status bar only (F6) |
| Timeline | Dot only | Misleading (F11) | Latest clipped (F21) | Dot |
| Inspector | None seen | Misleading (F11) | Good | "Build failed" with the reason, good. Edit conflict warning, good |
| Chat | Good | Long setup text (F20) | Good | No retry (F8), no New chat warning (F3) |
| Import window | Good | Not needed | Good | Error good, close while busy (F12) |
| Rename, New project | Not needed | Not needed | Focus and Escape (F13, F14) | Inline error, good |
| Review panel | Not needed | Missing for additions (F2) | Good | Scope not stated (F1) |
| Pin editor | Not needed | Good hint | Good | Loses the note (F4) |

## The six groups

**Interaction (Norman).** Signifier: F15. Mapping: F6, F16. Feedback: F6, F8. Gulf of execution: F15. Gulf of evaluation: F2. Conceptual model: F1, F17. Constraints: good in the import window, which blocks splitting too many bodies and says why.

**Heuristics.**

| Heuristic | Result |
|---|---|
| H1 System status | F2, F6, F11 |
| H2 Real-world words | F11, F19 |
| H3 Control and freedom | F3, F14 |
| H4 Consistency | F18. The frame stays put across tabs, good |
| H5 Error prevention | F1, F3 |
| H6 Recognition | Pins and Alt + click must be remembered (F15, F16). @ mentions are good |
| H7 Efficiency | Shortcuts exist but are not listed (F15) |
| H8 Minimalism | F19, F20 |
| H9 Error recovery | F4, F7, F8 |
| H10 Help | F15 |

**Perception.** Proximity: F5, F24. Similarity: F18. Figure and ground: F11. Contrast: the model gets the strongest contrast, which is right, but hints are too faint (F10).

**Language.** Checked by eye from the pictures, not with the copy-check tool. Repeats: "Select a part to see its steps" twice on one screen (F11), "Fit" and "Fit check" (F18), "Settings" and "Claude Code" several times in the setup text (F20).

**Sound.** No finding. The app is silent and does not need sound.

**Respect.** No finding. No pressure tactics, and costs are shown under the chat.

## Acceptance criteria

1. Given the model added a part, when the reply ends, then the review panel appears and counts it (F2). *Met.*
2. Given a review is open and I change a parameter myself, when I press Undo all, then my change is kept, or every change to be undone is listed before I confirm (F1). *Met: your change is kept.*
3. Given a saved chat, when I press New chat, then Undo is offered for at least 10 seconds and restores the messages and the model's context (F3). *Met: it is offered until the next message.*
4. If saving a pin fails, the editor stays open with my note and shows the reason. Given an unsaved note, when I right click elsewhere, then I am asked before it is discarded (F4). *Met, though the note is kept without asking.*
5. At 1000 × 640 with Print check, Fit check and Motion in use, no panel covers another or the caption (F5). *Met.*
6. Given an action in the view fails, then the error shows beside it in the error colour and stays until closed (F6). *Met: it shows at the top of the view.*
7. Given a greyed-out button, when I hover it, then it says why (F7). *Met for the three buttons named.*
8. If a reply fails, my message is kept and Try again resends it (F8). *Met.*
9. A screen reader announces each part's status in words, and a failed part says "failed" on screen (F9). *Partly: "built" is not in words.*
10. In both themes all normal text measures at least 4.5:1 (F10). *Partly checked: the theme colours are tested, fixed colours over the view are not.*
11. Given a project with no parts, then the view offers "Describe a part" and nothing asks me to select a part (F11). *Met.*
12. Given parts are being separated, when I close the window, then I am asked, and cancelling removes the half-written files (F12). *Changed: the window can't be closed during that step.*
13. With the keyboard alone, I can rename a part and reach every button. Escape closes any dialog and returns focus (F13, F14). *Partly: focus does not return.*
14. Given a new user, when they open Help, then the camera controls, Alt + click, the right-click menu and shortcuts are listed (F15). *Met.*
15. Given a pin on the far side, when I view from the front, then it is faded or hidden. Deleting a pin offers Undo (F16). *Met.*

## Next step

Still open: the unfinished parts of F9, F10, F14, F18 and F19.

A step-by-step walkthrough of the core task (describe a part, review the change, keep or undo it) would test F1, F2 and F15 from a newcomer's side.
