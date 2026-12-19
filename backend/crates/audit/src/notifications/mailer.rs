//! Carries the day's announcements to people who have not opened the console (`ExpiryMailer.java`).
//!
//! One message per owner, about their own secrets only, plus one copy to the configured global
//! recipients, who are the only ones who see more than their own. Each message is sent on its own,
//! and everything fails quietly: the console already holds every announcement.
//!
//! SMTP comes from `spring.mail.*` (`SPRING_MAIL_HOST`, …). Without a host no sender is built and
//! nothing is sent, as Spring Boot builds no `JavaMailSender` then.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use janus_core::config::{EmailConfig, MailConfig};
use lettre::message::header::ContentType;
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use super::{ExpiryStage, Notification};

/// One plain-text message, as `SimpleMailMessage` carried it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub text: String,
}

pub type SendFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>>;

/// What delivers a message: SMTP in production, a recorder in tests.
pub trait MailSender: Send + Sync + 'static {
    fn send<'a>(&'a self, mail: &'a Mail) -> SendFuture<'a>;
}

/// SMTP through lettre, configured like `JavaMailSenderImpl`: STARTTLS when
/// `mail.smtp.starttls.enable` (opportunistic, as JavaMail does without `starttls.required`),
/// authentication only when `mail.smtp.auth` and a username are set.
pub struct SmtpSender {
    transport: AsyncSmtpTransport<Tokio1Executor>,
}

impl SmtpSender {
    pub fn new(config: &MailConfig) -> anyhow::Result<Self> {
        let tls =
            if config.starttls { Tls::Opportunistic(TlsParameters::new(config.host.clone())?) } else { Tls::None };
        let mut builder =
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(config.host.clone()).port(config.port).tls(tls);
        if config.auth
            && let Some(username) = &config.username
        {
            builder =
                builder.credentials(Credentials::new(username.clone(), config.password.clone().unwrap_or_default()));
        }
        Ok(Self { transport: builder.build() })
    }
}

impl MailSender for SmtpSender {
    fn send<'a>(&'a self, mail: &'a Mail) -> SendFuture<'a> {
        Box::pin(async move {
            let mut message = Message::builder().from(mail.from.parse::<Mailbox>()?).subject(mail.subject.clone());
            for to in &mail.to {
                message = message.to(to.parse::<Mailbox>()?);
            }
            let message = message.header(ContentType::TEXT_PLAIN).body(mail.text.clone())?;
            self.transport.send(message).await?;
            Ok(())
        })
    }
}

/// An account as the mailer needs it: where to write, and whether anybody is there to read it.
#[derive(Debug, Clone, FromRow)]
pub struct Owner {
    pub id: Uuid,
    pub email: String,
    pub enabled: bool,
}

pub struct ExpiryMailer {
    sender: Option<Arc<dyn MailSender>>,
    settings: EmailConfig,
    zone: Tz,
}

impl ExpiryMailer {
    pub fn new(sender: Option<Arc<dyn MailSender>>, settings: EmailConfig, zone: Tz) -> Self {
        Self { sender, settings, zone }
    }

    /// Built from the configuration: an SMTP sender when `SPRING_MAIL_HOST` is set, none otherwise.
    pub fn from_config(mail: Option<&MailConfig>, settings: EmailConfig, zone: Tz) -> anyhow::Result<Self> {
        let sender = match mail {
            Some(config) => Some(Arc::new(SmtpSender::new(config)?) as Arc<dyn MailSender>),
            None => None,
        };
        Ok(Self::new(sender, settings, zone))
    }

    /// Reads the owners of `raised` and sends. A failure to read them is logged, never returned:
    /// the announcements are already committed.
    pub async fn send(&self, db: &PgPool, raised: &[Notification]) -> usize {
        if !self.settings.enabled || raised.is_empty() {
            return 0;
        }
        let mut ids: Vec<Uuid> = raised.iter().map(|n| n.owner_id).collect();
        ids.sort();
        ids.dedup();
        let owners = match sqlx::query_as::<_, Owner>("SELECT id, email, enabled FROM accounts WHERE id = ANY($1)")
            .bind(&ids)
            .fetch_all(db)
            .await
        {
            Ok(owners) => owners,
            Err(err) => {
                tracing::error!("Could not read who to tell about expiring secrets: {err}");
                return 0;
            }
        };
        self.deliver_all(&owners, raised, Utc::now()).await
    }

    /// One message per enabled owner, then one to the global recipients. Answers how many went.
    pub async fn deliver_all(&self, owners: &[Owner], raised: &[Notification], now: DateTime<Utc>) -> usize {
        if !self.settings.enabled || raised.is_empty() {
            return 0;
        }
        // Spring only builds a sender once spring.mail.host is set. Saying so is more useful than an
        // obscure failure on the one morning the message mattered.
        let Some(sender) = &self.sender else {
            tracing::warn!(
                "Expiry mail is enabled but no mail sender is configured; set spring.mail.host to enable it"
            );
            return 0;
        };

        let mut by_owner: BTreeMap<Uuid, Vec<Notification>> = BTreeMap::new();
        for n in raised {
            by_owner.entry(n.owner_id).or_default().push(n.clone());
        }
        let owners: HashMap<Uuid, &Owner> = owners.iter().map(|o| (o.id, o)).collect();

        let mut sent = 0;
        for (id, about) in &by_owner {
            let Some(owner) = owners.get(id) else { continue };
            if !owner.enabled {
                continue; // Nobody to read it; the console still holds the row.
            }
            if self.deliver(sender.as_ref(), vec![owner.email.clone()], about, now).await {
                sent += 1;
            }
        }

        let watchers: Vec<String> =
            self.settings.recipients.iter().map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
        if !watchers.is_empty() && self.deliver(sender.as_ref(), watchers, raised, now).await {
            sent += 1;
        }

        tracing::info!("Sent {sent} expiry message(s) covering {} secret(s)", raised.len());
        sent
    }

    async fn deliver(
        &self,
        sender: &dyn MailSender,
        to: Vec<String>,
        about: &[Notification],
        now: DateTime<Utc>,
    ) -> bool {
        let mail = self.compose(to, about, now);
        match sender.send(&mail).await {
            Ok(()) => true,
            Err(err) => {
                // Logged without the address, which is somebody's identity, and without stopping.
                tracing::error!(
                    "Could not send an expiry notification; the announcements remain in the console: {err}"
                );
                false
            }
        }
    }

    pub fn compose(&self, to: Vec<String>, about: &[Notification], now: DateTime<Utc>) -> Mail {
        Mail {
            from: self.settings.from.clone(),
            to,
            // A subject is one header line, and the names in it were typed by an operator.
            subject: one_line(&format!("{} {}", self.settings.subject_prefix, summary(about, now))),
            text: self.body(about, now),
        }
    }

    fn body(&self, raised: &[Notification], now: DateTime<Utc>) -> String {
        let mut text = String::from(
            "Janus holds these secrets on your services' behalf, and the dates recorded for them \
             have come due. Rotate the key upstream, then store the new value and its new date \
             in Janus.\n\n",
        );
        let mut items: Vec<&Notification> = raised.iter().collect();
        items.sort_by(|a, b| b.stage.cmp(&a.stage).then(a.expires_at.cmp(&b.expires_at)));
        for item in items {
            let days = ExpiryStage::days_remaining(item.expires_at, now);
            let when =
                if days < 0 { format!("expired {} day(s) ago", -days) } else { format!("expires in {days} day(s)") };
            let label = if item.stage == ExpiryStage::Expired { "EXPIRED" } else { "DUE" };
            let date = item.expires_at.with_timezone(&self.zone).format("%Y-%m-%d");
            text.push_str(&format!(
                "  {label:<8} {} ({}) \u{2014} {when}, {date}\n",
                item.credential_name, item.provider_name
            ));
        }
        text.push_str("\nThis is the only notice sent for each stage.");
        text
    }
}

/// Collapses anything a header cannot carry into a single space, so a subject stays one line.
fn one_line(value: &str) -> String {
    let flattened: String = value.chars().map(|c| if c < '\u{20}' || c == '\u{7f}' { ' ' } else { c }).collect();
    // `String.trim()` strips every char up to U+0020.
    flattened.trim_matches(|c: char| c <= ' ').to_string()
}

/// The subject states the worst of it, which is what decides whether the mail is opened now.
fn summary(raised: &[Notification], now: DateTime<Utc>) -> String {
    let worst = raised.iter().map(|n| n.stage).max().unwrap_or(ExpiryStage::Notice);
    if let [only] = raised {
        let days = ExpiryStage::days_remaining(only.expires_at, now);
        return if worst == ExpiryStage::Expired {
            format!("{} has expired", only.credential_name)
        } else {
            format!("{} expires in {days} day(s)", only.credential_name)
        };
    }
    if worst == ExpiryStage::Expired {
        format!("{} API keys need attention, some already expired", raised.len())
    } else {
        format!("{} API keys are approaching expiry", raised.len())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records every message; refuses the first `refuse` of them.
    #[derive(Default)]
    pub struct Recorder {
        pub sent: Mutex<Vec<Mail>>,
        pub refuse: Mutex<usize>,
    }

    impl MailSender for Recorder {
        fn send<'a>(&'a self, mail: &'a Mail) -> SendFuture<'a> {
            Box::pin(async move {
                self.sent.lock().unwrap().push(mail.clone());
                let mut refuse = self.refuse.lock().unwrap();
                if *refuse > 0 {
                    *refuse -= 1;
                    anyhow::bail!("refused");
                }
                Ok(())
            })
        }
    }

    pub fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-08-10T09:00:00Z").unwrap().with_timezone(&Utc)
    }

    pub fn settings(enabled: bool, recipients: &[&str]) -> EmailConfig {
        EmailConfig {
            enabled,
            recipients: recipients.iter().map(|r| r.to_string()).collect(),
            from: "janus@localhost".into(),
            subject_prefix: "[Janus]".into(),
        }
    }

    fn owner(name: &str) -> Owner {
        Owner { id: Uuid::new_v4(), email: format!("{name}@example.com"), enabled: true }
    }

    fn announcement(owner: &Owner, secret: &str, days: i64) -> Notification {
        Notification {
            id: Uuid::new_v4(),
            stage: ExpiryStage::Warning,
            credential_id: Uuid::new_v4(),
            owner_id: owner.id,
            credential_name: secret.into(),
            provider_name: "Payments".into(),
            expires_at: now() + chrono::Duration::days(days),
            created_at: now(),
            read_at: None,
        }
    }

    fn mailer(recorder: &Arc<Recorder>, recipients: &[&str]) -> ExpiryMailer {
        ExpiryMailer::new(Some(recorder.clone() as Arc<dyn MailSender>), settings(true, recipients), Tz::UTC)
    }

    #[tokio::test]
    async fn sends_one_message_per_owner_rather_than_one_for_everybody() {
        let (ada, bo) = (owner("ada"), owner("bo"));
        let recorder = Arc::new(Recorder::default());
        let raised = [announcement(&ada, "ada-key", 5), announcement(&bo, "bo-key", 3)];
        mailer(&recorder, &[]).deliver_all(&[ada.clone(), bo.clone()], &raised, now()).await;

        let sent = recorder.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let mut to: Vec<&str> = sent.iter().map(|m| m.to[0].as_str()).collect();
        to.sort();
        assert_eq!(to, vec![ada.email.as_str(), bo.email.as_str()]);
    }

    #[tokio::test]
    async fn never_tells_one_owner_about_anothers_secrets() {
        let (ada, bo) = (owner("ada"), owner("bo"));
        let recorder = Arc::new(Recorder::default());
        let raised = [announcement(&ada, "ada-key", 5), announcement(&bo, "bo-key", 3)];
        mailer(&recorder, &[]).deliver_all(&[ada.clone(), bo.clone()], &raised, now()).await;

        for message in recorder.sent.lock().unwrap().iter() {
            let to_ada = message.to[0] == ada.email;
            assert!(message.text.contains(if to_ada { "ada-key" } else { "bo-key" }));
            assert!(!message.text.contains(if to_ada { "bo-key" } else { "ada-key" }));
        }
    }

    #[tokio::test]
    async fn still_copies_the_global_recipients_when_any_are_configured() {
        let (ada, bo) = (owner("ada"), owner("bo"));
        let recorder = Arc::new(Recorder::default());
        let raised = [announcement(&ada, "ada-key", 5), announcement(&bo, "bo-key", 3)];
        mailer(&recorder, &["ops@example.com", " "]).deliver_all(&[ada, bo], &raised, now()).await;

        let sent = recorder.sent.lock().unwrap();
        let to_ops: Vec<&Mail> = sent.iter().filter(|m| m.to == ["ops@example.com"]).collect();
        assert_eq!(to_ops.len(), 1);
        assert!(to_ops[0].text.contains("ada-key") && to_ops[0].text.contains("bo-key"));
    }

    #[tokio::test]
    async fn sends_nothing_when_nobody_is_configured_to_be_told() {
        let ada = owner("ada");
        let recorder = Arc::new(Recorder::default());
        let mailer = ExpiryMailer::new(Some(recorder.clone() as Arc<dyn MailSender>), settings(false, &[]), Tz::UTC);
        assert_eq!(mailer.deliver_all(std::slice::from_ref(&ada), &[announcement(&ada, "ada-key", 5)], now()).await, 0);
        assert!(recorder.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn without_a_relay_nothing_is_sent() {
        let ada = owner("ada");
        let mailer = ExpiryMailer::from_config(None, settings(true, &["ops@example.com"]), Tz::UTC).unwrap();
        assert_eq!(mailer.deliver_all(std::slice::from_ref(&ada), &[announcement(&ada, "ada-key", 5)], now()).await, 0);
    }

    #[tokio::test]
    async fn a_refused_message_does_not_stop_the_rest() {
        let (ada, bo) = (owner("ada"), owner("bo"));
        let recorder = Arc::new(Recorder { refuse: Mutex::new(1), ..Recorder::default() });
        let raised = [announcement(&ada, "ada-key", 5), announcement(&bo, "bo-key", 3)];
        let sent = mailer(&recorder, &[]).deliver_all(&[ada, bo], &raised, now()).await;
        assert_eq!(recorder.sent.lock().unwrap().len(), 2);
        assert_eq!(sent, 1);
    }

    #[tokio::test]
    async fn a_disabled_owner_is_not_written() {
        let ada = owner("ada");
        let bo = Owner { enabled: false, ..owner("bo") };
        let recorder = Arc::new(Recorder::default());
        let raised = [announcement(&ada, "ada-key", 5), announcement(&bo, "bo-key", 3)];
        mailer(&recorder, &[]).deliver_all(&[ada.clone(), bo], &raised, now()).await;
        let sent = recorder.sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to, [ada.email]);
    }

    #[tokio::test]
    async fn the_subject_names_what_is_due() {
        let ada = owner("ada");
        let recorder = Arc::new(Recorder::default());
        mailer(&recorder, &[])
            .deliver_all(std::slice::from_ref(&ada), &[announcement(&ada, "ada-key", 5)], now())
            .await;
        let sent = recorder.sent.lock().unwrap();
        assert_eq!(sent[0].subject, "[Janus] ada-key expires in 5 day(s)");
        assert_eq!(sent[0].from, "janus@localhost");
    }

    #[tokio::test]
    async fn a_name_carrying_a_newline_cannot_append_headers_to_the_subject() {
        let ada = owner("ada");
        let recorder = Arc::new(Recorder::default());
        let raised = [announcement(&ada, "ada-key\r\nBcc: elsewhere@example.com", 5)];
        mailer(&recorder, &[]).deliver_all(std::slice::from_ref(&ada), &raised, now()).await;
        let subject = recorder.sent.lock().unwrap()[0].subject.clone();
        assert!(!subject.contains('\r') && !subject.contains('\n'));
        assert!(subject.starts_with("[Janus]"));
    }

    #[test]
    fn the_body_lists_the_worst_first_with_its_date() {
        let ada = owner("ada");
        let mut expired = announcement(&ada, "old-key", -2);
        expired.stage = ExpiryStage::Expired;
        let due = announcement(&ada, "new-key", 5);
        let mailer = ExpiryMailer::new(None, settings(true, &[]), Tz::UTC);
        let mail = mailer.compose(vec![ada.email.clone()], &[due.clone(), expired.clone()], now());
        assert_eq!(
            mail.text,
            "Janus holds these secrets on your services' behalf, and the dates recorded for them have come due. \
             Rotate the key upstream, then store the new value and its new date in Janus.\n\n  \
             EXPIRED  old-key (Payments) \u{2014} expired 2 day(s) ago, 2026-08-08\n  \
             DUE      new-key (Payments) \u{2014} expires in 5 day(s), 2026-08-15\n\n\
             This is the only notice sent for each stage."
        );
        assert_eq!(mail.subject, "[Janus] 2 API keys need attention, some already expired");
        assert_eq!(summary(&[due.clone(), due.clone()], now()), "2 API keys are approaching expiry");
        assert_eq!(summary(&[expired], now()), "old-key has expired");
    }

    #[test]
    fn dates_are_read_in_the_configured_zone() {
        let ada = owner("ada");
        let mut late = announcement(&ada, "k", 0);
        late.expires_at = DateTime::parse_from_rfc3339("2026-08-15T23:30:00Z").unwrap().with_timezone(&Utc);
        let mailer = ExpiryMailer::new(None, settings(true, &[]), "Europe/Paris".parse().unwrap());
        assert!(mailer.compose(vec![], &[late], now()).text.contains("2026-08-16"));
    }

    #[test]
    fn an_smtp_sender_is_built_from_spring_mail_settings() {
        let config = MailConfig {
            host: "smtp.example.com".into(),
            port: 587,
            username: Some("janus".into()),
            password: Some("secret".into()),
            starttls: true,
            auth: true,
        };
        assert!(SmtpSender::new(&config).is_ok());
    }
}
