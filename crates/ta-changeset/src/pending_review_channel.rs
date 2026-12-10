// pending_review_channel.rs — the ReviewChannel for a server that must not wait.
//
// An MCP server's stdin and stdout ARE its transport: they carry the agent's
// JSON-RPC calls and the server's answers. A review channel that prompts on the
// terminal there writes a prompt into the JSON-RPC stream and then reads the
// agent's own next message as the "human's" answer, so the call never returns
// (and whatever the agent writes there can answer for the human).
//
// `PendingReviewChannel` is the channel such a server uses instead. It never
// reads, never writes, and never waits. A review request is not decided
// inline: `request_interaction` returns at once with
// `ReviewChannelError::AwaitingHuman`, and the caller reports the item as
// pending. The item itself is already durable (a draft is a `PendingReview`
// package under `.ta/pr_packages/`), which is where a person finds it: `ta draft
// approve`, the Studio, or the Wayfinder attention queue.

use crate::interaction::{
    ChannelCapabilities, InteractionRequest, InteractionResponse, Notification,
};
use crate::review_channel::{ReviewChannel, ReviewChannelError};

/// A [`ReviewChannel`] that records nothing, prompts nobody and decides nothing:
/// every request is answered with [`ReviewChannelError::AwaitingHuman`].
pub struct PendingReviewChannel {
    channel_id: String,
}

impl PendingReviewChannel {
    pub fn new() -> Self {
        Self {
            channel_id: "pending:human-review".to_string(),
        }
    }
}

impl Default for PendingReviewChannel {
    fn default() -> Self {
        Self::new()
    }
}

impl ReviewChannel for PendingReviewChannel {
    fn request_interaction(
        &self,
        request: &InteractionRequest,
    ) -> Result<InteractionResponse, ReviewChannelError> {
        Err(ReviewChannelError::AwaitingHuman(format!(
            "{} {} is waiting for a person to decide it; this server never waits on a review \
             channel. Approve it with `ta draft approve`, in the Studio, or from the Wayfinder \
             attention queue",
            request.kind, request.interaction_id
        )))
    }

    fn notify(&self, notification: &Notification) -> Result<(), ReviewChannelError> {
        tracing::info!(
            level = ?notification.level,
            message = %notification.message,
            "review notification not delivered: this channel has no recipient"
        );
        Ok(())
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            supports_async: true,
            supports_rich_media: false,
            supports_threads: false,
        }
    }

    fn channel_id(&self) -> &str {
        &self.channel_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn a_review_request_is_never_decided_inline() {
        let channel = PendingReviewChannel::new();
        let request = InteractionRequest::draft_review(Uuid::new_v4(), "Add feature", 2);
        let err = channel
            .request_interaction(&request)
            .expect_err("a pending channel must not produce a decision");
        let ReviewChannelError::AwaitingHuman(message) = err else {
            panic!("expected AwaitingHuman, got {err}");
        };
        assert!(message.contains("ta draft approve"), "{message}");
        assert!(message.contains("Studio"), "{message}");
        assert!(message.contains("Wayfinder"), "{message}");
        assert!(
            message.contains(&request.interaction_id.to_string()),
            "{message}"
        );
    }

    #[test]
    fn the_channel_declares_itself_asynchronous() {
        let channel = PendingReviewChannel::default();
        assert!(channel.capabilities().supports_async);
        assert_eq!(channel.channel_id(), "pending:human-review");
    }
}
