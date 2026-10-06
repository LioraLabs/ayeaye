//! A question about Butler's previous answer: the material that answer was
//! made from, handed to the phraser to speak from.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::route::{LAST_ANSWER, Target};

use super::{Ctx, Verb};

pub const VERB: Verb = Verb {
    intent: LAST_ANSWER,
    run,
};

/// What the brief says when nothing was kept behind the last answer.
const NOTHING_KEPT: &str = "Nothing more was kept behind the last answer than what was said aloud.";

fn run<'a>(
    ctx: &'a Ctx,
    _: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(async move {
        Ok(match ctx.material.as_deref() {
            Some(m) if !m.trim().is_empty() => m.to_string(),
            _ => NOTHING_KEPT.into(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cliban::Cliban;
    use crate::verbs::fakes;

    #[tokio::test]
    async fn the_kept_material_is_the_brief_and_none_says_nothing_was_kept() {
        let mut ctx = fakes::ctx(Cliban::new("/nonexistent/cliban".into()), None, "");
        assert_eq!(run(&ctx, None).await.unwrap(), NOTHING_KEPT);
        ctx.material = Some("database is locked\nsecond line".into());
        assert_eq!(
            run(&ctx, None).await.unwrap(),
            "database is locked\nsecond line"
        );
    }
}
