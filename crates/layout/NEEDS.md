# Wanted from nw-dom

Small things the renderer worked around or that make pages look different from Chrome.

- `<table border>`: the presentational hint resets the border color to `currentcolor`; Chrome keeps `gray`.
- `input[type=range]`: drop `height: 16px` from ua.css; layout supplies it. With `appearance: none` Chrome uses the height of the track.
- `select`: the background should be `ButtonFace`. Untouched selects are drawn natively in white anyway, styled ones are gray in Chrome.
- Border and outline widths should be snapped at computed-value time with `MediaContext::scale`: `max(1, floor(w * scale)) / scale` for nonzero widths. Chrome does this, so a 1px border is one device pixel at 150%.
