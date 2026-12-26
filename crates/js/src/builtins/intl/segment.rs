//! `Intl.Segmenter`, by the rules of Unicode that need no dictionary.

use super::*;
use std::cell::Cell;
use unicode_segmentation::UnicodeSegmentation;

struct Segmenter {
    locale: String,
    granularity: &'static str,
}
impl Host for Segmenter {}

/// A string cut into pieces: where each one ends, and for words whether it is one.
struct Segments {
    text: JsStr,
    ends: Vec<(u32, Option<bool>)>,
}
impl Host for Segments {}

impl Segments {
    fn new(text: JsStr, granularity: &str) -> Segments {
        // Lone surrogates turn into U+FFFD, which is one unit as well.
        let s = String::from_utf16_lossy(&text.units());
        let mut end = 0;
        let mut piece = |p: &str, word| {
            end += p.encode_utf16().count() as u32;
            (end, word)
        };
        let ends = match granularity {
            "word" => {
                s.split_word_bounds().map(|p| piece(p, Some(p.chars().any(char::is_alphanumeric)))).collect()
            }
            "sentence" => s.split_sentence_bounds().map(|p| piece(p, None)).collect(),
            _ => s.graphemes(true).map(|p| piece(p, None)).collect(),
        };
        Segments { text, ends }
    }

    fn get(&self, ctx: &Context, i: usize) -> Value {
        let start = if i == 0 { 0 } else { self.ends[i - 1].0 };
        let (end, word) = self.ends[i];
        let mut fields = vec![
            ("segment", self.text.substring(start as usize, end as usize).into()),
            ("index", start.into()),
            ("input", self.text.clone().into()),
        ];
        fields.extend(word.map(|w| ("isWordLike", w.into())));
        record(ctx, fields)
    }
}

struct SegmentIterator {
    segments: Value,
    next: Cell<usize>,
}
impl Host for SegmentIterator {
    fn trace(&self, t: &mut heap::Tracer) {
        self.segments.as_object().iter().for_each(|o| t.object(o));
    }
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let list = locale::locale_list(ctx, a.at(0))?;
        let o = options_object(ctx, a.at(1))?;
        locale::matcher(ctx, &o)?;
        let granularity = choice(ctx, &o, "granularity", &["grapheme", "word", "sentence"], "grapheme")?;
        let locale = locale::resolve(&list, Vec::new()).locale;
        instance(ctx, nt, I::IntlSegmenterP, Segmenter { locale, granularity })
    };
    class(
        ctx,
        intl,
        "Segmenter",
        I::IntlSegmenterP,
        (0, ctor),
        &[
            ("segment", 1, |ctx, t, a| {
                let f = this_host::<Segmenter>(ctx, t)?;
                let s = ctx.to_string(a.at(0))?;
                let segments = Segments::new(s, f.granularity);
                Ok(ctx.new_host(segments, ctx.intr(I::IntlSegmentsP)).into())
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<Segmenter>(ctx, t)?;
                let fields = vec![("locale", f.locale.as_str().into()), ("granularity", f.granularity.into())];
                Ok(record(ctx, fields))
            }),
        ],
    );
    let segments = Object::new(Kind::Ordinary, Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(I::IntlSegmentsP, &segments);
    ctx.method(&segments, "containing", 1, |ctx, t, a| {
        let s = this_host::<Segments>(ctx, t)?;
        let i = ctx.to_integer(a.at(0))?;
        if i < 0.0 || i >= s.text.len() as f64 {
            return Ok(Value::Undefined);
        }
        Ok(s.get(ctx, s.ends.partition_point(|&(end, _)| end as f64 <= i)))
    });
    ctx.method(&segments, Sym::Iterator, 0, |ctx, t, _| {
        this_host::<Segments>(ctx, t)?;
        let it = SegmentIterator { segments: t.clone(), next: Cell::new(0) };
        Ok(ctx.new_host(it, ctx.intr(I::IntlSegmentIteratorP)).into())
    });
    let it = Object::new(Kind::Ordinary, Some(ctx.intr(I::IteratorP)));
    ctx.realm.set_intr(I::IntlSegmentIteratorP, &it);
    ctx.method(&it, "next", 0, |ctx, t, _| {
        let it = this_host::<SegmentIterator>(ctx, t)?;
        let s = this_host::<Segments>(ctx, &it.segments)?;
        let i = it.next.get();
        if i == s.ends.len() {
            return Ok(ctx.iter_result(Value::Undefined, true).into());
        }
        it.next.set(i + 1);
        Ok(ctx.iter_result(s.get(ctx, i), false).into())
    });
    ctx.def(&it, Sym::ToStringTag, "Segmenter String Iterator", CONFIG);
}
