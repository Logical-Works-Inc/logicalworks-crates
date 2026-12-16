//! Ceremony reference app: request, model draft, approval, send.
use lgwks_runtime::app::{App, Effect, Method, Provider, ReplyTag};
use lgwks_runtime::cap::Cap;
use std::error::Error;

/// The model and notifier stand-in behind the reference.
struct DraftSend;
impl Provider for DraftSend {
    /// Answer asks with the tenant and prompt size, sends as queued.
    fn dispatch(&self, tenant: &str, effect: &Effect) -> Option<Vec<u8>> {
        if let Effect::Ask { ref prompt, .. } = *effect {
            return Some([tenant.as_bytes(), prompt.len().to_string().as_bytes()].concat());
        }
        matches!(*effect, Effect::Send { .. }).then(|| b"queued".to_vec())
    }
}
/// Build the reference app, check it, and report readiness.
fn main() -> Result<(), Box<dyn Error>> {
    let app = App::new("ceremony")
        .grant(Cap::new("app.ask"))
        .grant(Cap::notify())
        .grant(Cap::new("app.approval"))
        .provider(DraftSend)
        .route(Method::POST, "/request", |_: &mut (), body: String| {
            vec![
                Effect::reply(201, b"parked".to_vec()),
                Effect::Ask {
                    prompt: body.into(),
                    reply_to: ReplyTag::new("drafted"),
                },
            ]
        })
        .on(ReplyTag::new("drafted"), |_: &mut (), input| {
            if let lgwks_runtime::app::EffectResult::Value(ref bytes) = *input.result() {
                let text = String::from_utf8_lossy(bytes).into_owned();
                vec![Effect::AwaitApproval {
                    what: text.into(),
                    reply_to: ReplyTag::new("approved"),
                }]
            } else {
                vec![Effect::reply(502, b"no draft".to_vec())]
            }
        })
        .on(ReplyTag::new("approved"), |_: &mut (), _| {
            vec![Effect::Send {
                to: "ops".into(),
                body: b"sealed".to_vec().into(),
                reply_to: ReplyTag::new("sent"),
            }]
        });
    app.check()?;
    Ok(())
}
