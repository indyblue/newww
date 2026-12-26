# Wanted from nw-dom

Small things the renderer worked around or that make pages look different from Chrome.

- `hr` borders are `#eee` in Chrome's result (`border: 1px inset #eee`); `gray` looks too heavy.
- The monospace size quirk (13/16) should apply only while the size still comes from `medium`. With `body { font: 14px Arial }`, Chrome shows `pre` and `code` at 14px; we compute 11.4px.
- Disabled text fields: Chrome's text color is `rgb(84, 84, 84)`, not 30% of the text color. Buttons and selects are right.
- `<table border>`: the presentational hint resets the border color to `currentcolor`; Chrome keeps `gray`.
