# Skill: Humanlike Desktop & Browser Control
When operating desktop apps or Chrome on the owner's PC:
1. Inspect the right monitor (`inspect_screen`, screen=1 or 2) to get Visual Set-of-Marks `[#1]..[#16]` and `@(x,y)` coordinates.
2. Prefer `ui_interact(action="batch", steps=[...])` to execute multi-step focus/hotkey/type/click sequences in a single fast roundtrip.
3. Never auto-send messages on Discord, Gmail, or financial forms without explicit owner confirmation.
