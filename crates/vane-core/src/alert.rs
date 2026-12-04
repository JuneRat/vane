//! Operator notification format; receiver credentials remain in SecretString.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertFormat {
    #[default]
    Webhook,
    Telegram,
    Feishu,
    Wecom,
    Dingtalk,
    Bark,
    Gotify,
}

impl std::str::FromStr for AlertFormat {
    type Err = crate::entity::InvariantError;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "webhook" => Ok(Self::Webhook),
            "telegram" => Ok(Self::Telegram),
            "feishu" => Ok(Self::Feishu),
            "wecom" => Ok(Self::Wecom),
            "dingtalk" => Ok(Self::Dingtalk),
            "bark" => Ok(Self::Bark),
            "gotify" => Ok(Self::Gotify),
            _ => Err(crate::entity::InvariantError(
                "alert_format must be webhook, telegram, feishu, wecom, dingtalk, bark or gotify"
                    .into(),
            )),
        }
    }
}
