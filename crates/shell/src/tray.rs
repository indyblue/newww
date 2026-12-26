//! Pixels for tray icons. The rest is `js/tray.js`.

use nw_js::{Args, Context, JsResult, Object, Value};
use std::sync::Arc;

/// Larger icons only make messages long.
const MAX_SIDE: u32 = 128;

/// Width, height and ARGB bytes of a picture file, scaled down to a sensible size.
fn argb(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut i = Arc::new(nw_gfx::image::decode(bytes).ok()?);
    let long = i.w.max(i.h);
    if long > MAX_SIDE {
        let side = |n: u32| (n * MAX_SIDE / long).max(1);
        i = i.resized(side(i.w), side(i.h));
    }
    let mut data = i.to_rgba();
    for p in data.chunks_mut(4) {
        p.rotate_right(1);
    }
    Some((i.w, i.h, data))
}

pub fn native(ctx: &mut Context) -> JsResult<Object> {
    let o = ctx.new_object();
    // (file contents) -> [width, height, bytes], or null if they are not a picture
    ctx.method(&o, "pixels", 1, |ctx, _, args| {
        let found = nw_node::util::with_bytes(args.at(0), argb).flatten();
        let Some((w, h, data)) = found else { return Ok(Value::Null) };
        let data = nw_node::util::uint8_array(ctx, data);
        Ok(ctx.new_array(vec![w.into(), h.into(), data]).into())
    });
    Ok(o)
}
