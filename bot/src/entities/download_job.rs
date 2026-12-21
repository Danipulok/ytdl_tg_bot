//! A durable unit of download work pulled off the Redis queue by a worker.
//!
//! Carries everything a worker needs to rebuild the original interactor input without the source
//! `Update`: where to send the result ([`JobTarget`]), the URL, the parsed [`Params`] and the
//! chat's [`ChatConfig`].

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::{
    entities::{ChatConfig, Params},
    value_objects::{video_preferences::VideoPreferences, MediaType, SelectedMedia},
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visibility {
    #[default]
    Shown,
    Hidden,
}

impl Visibility {
    #[must_use]
    pub const fn from_is_visible(is_visible: bool) -> Self {
        if is_visible {
            Self::Shown
        } else {
            Self::Hidden
        }
    }
}

/// Per-message presentation, independent of the downloaded file and its cache entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaOptions {
    pub has_spoiler: bool,
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub description: Visibility,
    #[serde(default)]
    pub post_text: Visibility,
}

impl MediaOptions {
    /// Applies the sender's caption settings; a sender without settings sees both.
    #[must_use]
    pub fn with_captions(self, own_chat_cfg: Option<&ChatConfig>) -> Self {
        let Some(chat_cfg) = own_chat_cfg else {
            return self;
        };

        Self {
            description: Visibility::from_is_visible(chat_cfg.description_is_visible),
            post_text: Visibility::from_is_visible(chat_cfg.post_text_is_visible),
            ..self
        }
    }

    #[must_use]
    pub fn shown_description(self, description: Option<&str>) -> Option<&str> {
        description.filter(|_| self.description == Visibility::Shown)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadJob {
    pub job_id: Uuid,
    pub media_type: MediaType,
    /// Always `Some` for [`JobTarget::Command`]; may be `None` for inline (URL came via the result).
    pub url: Option<Url>,
    pub params: Params,
    pub chat_cfg: ChatConfig,
    pub link_is_visible: bool,
    #[serde(default)]
    pub media_options: MediaOptions,
    #[serde(default)]
    pub video_preferences: VideoPreferences,
    pub target: JobTarget,
    #[serde(default)]
    pub progress_message_id: Option<i64>,
    #[serde(default)]
    pub base_text: Option<String>,
    /// Auto jobs carry no committed media type: the worker classifies (video -> audio -> photo) and
    /// runs the auto download. `media_type` is an ignored placeholder for these.
    #[serde(default)]
    pub auto: bool,
    /// For auto jobs: run silently (no progress message). Set for group chats.
    #[serde(default)]
    pub quiet: bool,
    #[serde(default)]
    pub selected_media: Option<SelectedMedia>,
}

impl DownloadJob {
    /// Builds a fresh job with a new `job_id` for the given target.
    #[must_use]
    pub fn new(
        media_type: MediaType,
        url: Option<Url>,
        params: Params,
        chat_cfg: ChatConfig,
        link_is_visible: bool,
        target: JobTarget,
    ) -> Self {
        Self {
            job_id: Uuid::now_v7(),
            media_type,
            url,
            params,
            chat_cfg,
            link_is_visible,
            media_options: MediaOptions::default(),
            video_preferences: VideoPreferences::default(),
            target,
            progress_message_id: None,
            base_text: None,
            auto: false,
            quiet: false,
            selected_media: None,
        }
    }

    #[must_use]
    pub fn with_auto(mut self, quiet: bool) -> Self {
        self.auto = true;
        self.quiet = quiet;
        self
    }

    #[must_use]
    pub fn with_progress_reuse(mut self, progress_message_id: i64, base_text: Option<String>) -> Self {
        self.progress_message_id = Some(progress_message_id);
        self.base_text = base_text;
        self
    }
}

/// Where the worker delivers the result and which interactor it routes to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum JobTarget {
    Command { chat_id: i64, message_id: i64 },
    Inline { inline_message_id: String, result_id: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_attempt_metadata_does_not_prevent_delivery() {
        let job = DownloadJob::new(
            MediaType::Video,
            Some(Url::parse("https://example.com/media").unwrap()),
            Params::default(),
            ChatConfig::new(1, false, "en".into()),
            true,
            JobTarget::Command { chat_id: 1, message_id: 2 },
        );
        let mut payload = serde_json::to_value(&job).unwrap();
        payload["attempts"] = 2.into();
        payload.as_object_mut().unwrap().remove("selected_media");
        payload.as_object_mut().unwrap().remove("media_options");
        let decoded: DownloadJob = serde_json::from_value(payload).unwrap();
        assert_eq!(decoded.job_id, job.job_id);
        assert!(decoded.selected_media.is_none());
        assert_eq!(decoded.media_options, MediaOptions::default());
        assert_eq!(decoded.url, job.url);
        assert!(serde_json::to_value(decoded).unwrap().get("attempts").is_none());
    }

    #[test]
    fn queued_jobs_without_caption_settings_keep_every_caption() {
        let mut chat_cfg = ChatConfig::new(1, false, "en".into());
        chat_cfg.description_is_visible = false;
        chat_cfg.post_text_is_visible = false;

        let mut job = DownloadJob::new(
            MediaType::Video,
            None,
            Params::default(),
            chat_cfg,
            false,
            JobTarget::Command { chat_id: 1, message_id: 2 },
        );

        job.media_options.description = Visibility::Hidden;
        job.media_options.post_text = Visibility::Hidden;

        let mut payload = serde_json::to_value(&job).unwrap();
        for (object, field) in [
            ("chat_cfg", "description_is_visible"),
            ("chat_cfg", "post_text_is_visible"),
            ("media_options", "description"),
            ("media_options", "post_text"),
        ] {
            payload[object].as_object_mut().unwrap().remove(field);
        }

        let decoded: DownloadJob = serde_json::from_value(payload).unwrap();

        assert!(decoded.chat_cfg.description_is_visible && decoded.chat_cfg.post_text_is_visible);
        assert_eq!(decoded.media_options, MediaOptions::default());
    }

    #[test]
    fn sender_caption_settings_hide_only_what_the_sender_turned_off() {
        let mut sender = ChatConfig::new(1, false, "en".into());
        sender.post_text_is_visible = false;

        let options = MediaOptions {
            has_spoiler: true,
            ..Default::default()
        };

        let hidden = options.with_captions(Some(&sender));

        assert_eq!(
            (hidden.has_spoiler, hidden.description, hidden.post_text),
            (true, Visibility::Shown, Visibility::Hidden)
        );

        assert_eq!(options.with_captions(None), options);
        assert_eq!(hidden.shown_description(Some("text")), Some("text"));

        sender.description_is_visible = false;
        assert_eq!(options.with_captions(Some(&sender)).shown_description(Some("text")), None);
    }
}
