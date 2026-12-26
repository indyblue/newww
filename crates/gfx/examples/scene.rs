//! Paints a test scene: `cargo run -p nw-gfx --example scene out.png`.
use nw_gfx::*;
use std::sync::Arc;

fn main() {
    let mut l = DisplayList::new();
    let ctx = FontContext::new();
    let t = std::time::Instant::now();
    let desc = |f: &str, size: f32, weight: f32| FontDesc { families: vec![f.into()], size, weight, ..Default::default() };
    l.fill_rect(Rect::new(0., 0., 900., 700.), Color::rgb(245, 246, 250));
    let line = |l: &mut DisplayList, d: &FontDesc, s: &str, x: f32, y: f32, c: Color| {
        let set = ctx.resolve(d);
        for r in shape_line(&ctx, &set, s, None).0 {
            l.text(r, x, y, c);
        }
    };
    let dark = Color::rgb(17, 24, 39);
    for (i, (f, s, w)) in [
        ("sans-serif", 12., 400.), ("sans-serif", 14., 400.), ("sans-serif", 16., 400.), ("sans-serif", 16., 700.),
        ("serif", 18., 400.), ("monospace", 14., 400.), ("Roboto", 24., 500.), ("Liberation Sans", 16., 400.),
    ].iter().enumerate() {
        line(&mut l, &desc(f, *s, *w), &format!("{f} {s}/{w}: The quick brown fox jumps over 0123456789"), 20., 30. + 28. * i as f32, dark);
    }
    line(&mut l, &desc("sans-serif", 18., 400.), "漢字かな 한국어 العربية שלום Ελλάδα Привет 😀👍🏽🇫🇷 ✓ → ∑", 20., 265., dark);
    let italic = FontDesc { style: FontStyle::Italic, ..desc("Liberation Mono", 16., 700.) };
    line(&mut l, &italic, "Italic bold mono", 500., 265., dark);
    // Cards with shadows.
    for (i, r) in [0., 8., 40.].iter().enumerate() {
        let rr = RRect::uniform(Rect::new(20. + 150. * i as f32, 300., 120., 80.), *r);
        l.push(Cmd::Shadow(Box::new(Shadow { shape: rr, dx: 0., dy: 4., blur: 12., spread: 0., color: Color::rgba(0, 0, 0, 60), inset: false })));
        l.fill_rrect(rr, Color::WHITE);
        l.push(Cmd::Shadow(Box::new(Shadow { shape: rr, dx: 0., dy: 2., blur: 6., spread: 0., color: Color::rgba(0, 0, 0, 80), inset: true })));
    }
    // Borders.
    use BorderStyle::{Dashed, Dotted, Double, Groove, Inset, Solid};
    for (i, s) in [Solid, Dashed, Dotted, Double, Groove, Inset].into_iter().enumerate() {
        for (j, rad) in [0., 14.].iter().enumerate() {
            let c = Color::rgb(59, 130, 246);
            l.push(Cmd::Border(Box::new(Border {
                outer: RRect::uniform(Rect::new(20. + 90. * i as f32, 410. + 60. * j as f32, 80., 50.), *rad),
                widths: [4.; 4], colors: [c; 4], styles: [s; 4],
            })));
        }
    }
    let c = |r, g, b| Color::rgb(r, g, b);
    for (i, rad) in [0., 12., 40.].iter().enumerate() {
        l.push(Cmd::Border(Box::new(Border {
            outer: RRect::uniform(Rect::new(570. + 100. * i as f32, 410., 80., 80.), *rad),
            widths: [8., 4., 12., 2.], colors: [c(239, 68, 68), c(34, 197, 94), c(59, 130, 246), c(234, 179, 8)], styles: [Solid; 4],
        })));
    }
    // Gradients.
    let stops = vec![Stop { offset: 0., color: c(236, 72, 153) }, Stop { offset: 0.5, color: c(139, 92, 246) }, Stop { offset: 1., color: c(59, 130, 246) }];
    let kinds = [
        GradientKind::Linear { p0: pt(0., 0.), p1: pt(100., 100.) },
        GradientKind::Radial { c0: pt(50., 50.), r0: 0., c1: pt(50., 50.), r1: 50. },
        GradientKind::Conic { center: pt(50., 50.), start: 0. },
    ];
    for (i, k) in kinds.into_iter().enumerate() {
        l.push(Cmd::PushTransform(Affine::translate(20. + 120. * i as f32, 540.)));
        l.fill_rrect(RRect::uniform(Rect::new(0., 0., 100., 100.), 16.), Brush::Gradient(Arc::new(Gradient::new(k, stops.clone()))));
        l.push(Cmd::PopTransform);
    }
    // Rotated, translucent, blurred.
    l.push(Cmd::PushTransform(Affine::translate(460., 590.).then(&Affine::rotate(0.4))));
    l.push(Cmd::PushLayer(Box::new(Layer { opacity: 0.6, ..Default::default() })));
    l.fill_rrect(RRect::uniform(Rect::new(-40., -40., 80., 80.), 12.), c(16, 185, 129));
    line(&mut l, &desc("sans-serif", 20., 600.), "Rotate", -34., 6., Color::WHITE);
    l.push(Cmd::PopLayer);
    l.push(Cmd::PopTransform);
    l.push(Cmd::PushLayer(Box::new(Layer { filters: vec![Filter::Blur(3.)], ..Default::default() })));
    line(&mut l, &desc("sans-serif", 32., 600.), "Blurred", 540., 600., dark);
    l.push(Cmd::PopLayer);
    l.push(Cmd::PushLayer(Box::new(Layer {
        backdrop: vec![Filter::Blur(6.)], backdrop_shape: RRect::uniform(Rect::new(330., 310., 200., 60.), 12.), ..Default::default()
    })));
    l.fill_rrect(RRect::uniform(Rect::new(330., 310., 200., 60.), 12.), Color::rgba(255, 255, 255, 90));
    l.push(Cmd::PopLayer);
    let mut ring = PathBuilder::new();
    ring.push_circle(740., 590., 40.);
    ring.push_circle(740., 590., 20.);
    l.push(Cmd::Fill { path: Arc::new(ring.finish().unwrap()), rule: FillRule::EvenOdd, brush: dark.into() });
    eprintln!("build {:?}", t.elapsed());
    let s: f32 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let mut canvas = Canvas::new((900. * s) as u32, (700. * s) as u32);
    for _ in 0..3 {
        let t = std::time::Instant::now();
        render(&l, &mut canvas, s, None);
        eprintln!("render {:?}", t.elapsed());
    }
    std::fs::write(std::env::args().nth(1).unwrap(), canvas.to_png()).unwrap();
}
