//! Checked metadata facts used by MediaInfo probing.
use crate::control::{ControlError, valid_library_id};
use serde::Deserialize;
use serde_json::Value;
#[derive(Debug)]
pub struct Page {
    items: Vec<Item>,
    total: Option<u64>,
}
impl Page {
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn into_items(self) -> Vec<Item> {
        self.items
    }
    pub fn is_known_empty(&self) -> bool {
        self.total == Some(0) && self.items.is_empty()
    }
    pub fn parse(value: Value, limit: usize) -> Result<Self, ControlError> {
        if !(1..=200).contains(&limit) {
            return Err(ControlError::InvalidRequest);
        }
        let raw: RawPage = serde_json::from_value(value).map_err(|_| ControlError::Protocol)?;
        if raw.items.len() > limit {
            return Err(ControlError::Protocol);
        }
        let items = raw
            .items
            .into_iter()
            .map(Item::restore)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            items,
            total: raw.total,
        })
    }
}
#[derive(Debug)]
pub struct Item {
    id: String,
    path: Option<String>,
    sources: Vec<Source>,
}
impl Item {
    fn restore(raw: RawItem) -> Result<Self, ControlError> {
        if !valid_library_id(&raw.id) {
            return Err(ControlError::Protocol);
        }
        // An item duration cannot identify the runtime of a different version.
        let single_duration = (raw.sources.len() == 1).then_some(raw.duration).flatten();
        Ok(Self {
            id: raw.id,
            path: raw.path,
            sources: raw
                .sources
                .into_iter()
                .map(|source| Source {
                    id: source.id.filter(|id| valid_library_id(id)),
                    path: source.path,
                    duration: source.duration.or(single_duration),
                    streams: source.streams,
                })
                .collect(),
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }
}
#[derive(Debug)]
pub struct Source {
    id: Option<String>,
    path: Option<String>,
    duration: Option<u64>,
    streams: Vec<Value>,
}
impl Source {
    pub fn complete(&self) -> bool {
        self.duration.is_some_and(|ticks| ticks > 0) && complete(&self.streams)
    }

    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
    pub fn streams(&self) -> &[Value] {
        &self.streams
    }
}
#[derive(Deserialize)]
struct RawPage {
    #[serde(rename = "Items")]
    items: Vec<RawItem>,
    #[serde(rename = "TotalRecordCount")]
    total: Option<u64>,
}
#[derive(Deserialize)]
struct RawItem {
    #[serde(rename = "RunTimeTicks")]
    duration: Option<u64>,
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Path")]
    path: Option<String>,
    #[serde(rename = "MediaSources", default)]
    sources: Vec<RawSource>,
}
#[derive(Deserialize)]
struct RawSource {
    #[serde(rename = "RunTimeTicks")]
    duration: Option<u64>,
    #[serde(rename = "Id")]
    id: Option<String>,
    #[serde(rename = "Path")]
    path: Option<String>,
    #[serde(rename = "MediaStreams", default)]
    streams: Vec<Value>,
}
/// Missing audio is unknown, including silent files; never infer completeness.
pub fn complete(streams: &[Value]) -> bool {
    let video = streams
        .iter()
        .filter(|s| s["Type"] == "Video")
        .collect::<Vec<_>>();
    let audio = streams
        .iter()
        .filter(|s| s["Type"] == "Audio")
        .collect::<Vec<_>>();
    let codec = |s: &&Value| s["Codec"].as_str().is_some_and(|s| !s.is_empty());
    !video.is_empty()
        && !audio.is_empty()
        && video.iter().all(|s| {
            codec(s)
                && s["Width"].as_u64().is_some_and(|v| v > 0)
                && s["Height"].as_u64().is_some_and(|v| v > 0)
        })
        && audio.iter().all(|s| {
            codec(s)
                && s["Channels"].as_u64().is_some_and(|v| v > 0)
                && s["SampleRate"].as_u64().is_some_and(|v| v > 0)
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn duration_must_belong_to_the_source_or_an_unambiguous_item() {
        let source = json!({"Id":"v1","MediaStreams":[
            {"Type":"Video","Codec":"hevc","Width":3840,"Height":2160},
            {"Type":"Audio","Codec":"aac","Channels":2,"SampleRate":48000}
        ]});
        let mut timed = source.clone();
        timed["RunTimeTicks"] = json!(90000000);
        let page = Page::parse(
            json!({"Items":[
                {"Id":"a","MediaSources":[source]},
                {"Id":"b","RunTimeTicks":90000000,"MediaSources":[source]},
                {"Id":"c","RunTimeTicks":90000000,"MediaSources":[source,timed]},
                {"Id":"d","RunTimeTicks":0,"MediaSources":[source]}
            ]}),
            4,
        )
        .unwrap();
        let results: Vec<_> = page
            .items()
            .iter()
            .flat_map(Item::sources)
            .map(Source::complete)
            .collect();
        assert_eq!(results, [false, true, false, true, false]);
    }

    #[test]
    fn sdr_and_both_measured_hdr10_dialects_are_complete() {
        for video in [
            json!({"Type":"Video","Codec":"h264","Width":640,"Height":360}),
            json!({"Type":"Video","Codec":"hevc","Width":640,"Height":360,"VideoRange":"HDR","VideoRangeType":"HDR10","ColorSpace":"bt2020nc","ColorTransfer":"smpte2084","ColorPrimaries":"bt2020","BitDepth":10}),
            json!({"Type":"Video","Codec":"hevc","Width":640,"Height":360,"VideoRange":"HDR 10","ColorSpace":"bt2020nc","ColorTransfer":"smpte2084","ColorPrimaries":"bt2020","BitDepth":10}),
        ] {
            let mut streams = vec![
                video,
                json!({"Type":"Audio","Codec":"aac","Channels":2,"SampleRate":48000}),
            ];
            assert!(complete(&streams));
            streams[0].as_object_mut().unwrap().remove("Width");
            assert!(!complete(&streams));
        }
    }
    #[test]
    fn all_audio_and_video_tracks_must_have_probe_details() {
        let streams = vec![
            json!({"Type":"Video","Codec":"hevc","Width":3840,"Height":2160}),
            json!({"Type":"Audio","Codec":"aac","Channels":6,"SampleRate":48000}),
        ];
        assert!(complete(&streams));
        assert!(!complete(&[]));
        assert!(!complete(&streams[..1]));
        for key in ["Codec", "Channels", "SampleRate"] {
            let mut partial = streams.clone();
            partial[1].as_object_mut().unwrap().remove(key);
            assert!(!complete(&partial));
        }
        let mut partial = streams;
        partial.push(json!({"Type":"Audio","Codec":"aac"}));
        assert!(
            !complete(&partial),
            "second audio track may not be hidden by first complete one"
        );
    }
    #[test]
    fn external_metadata_is_bounded_and_ids_are_checked() {
        for value in [
            json!({}),
            json!({"Items": [{"Id":"../bad"}]}),
            json!({"Items":[{"Id":"a"},{"Id":"b"}]}),
            json!({"Items":[], "TotalRecordCount":"0"}),
        ] {
            assert_eq!(Page::parse(value, 1).unwrap_err(), ControlError::Protocol);
        }
        assert!(Page::parse(json!({"Items":[]}), 0).is_err());
        assert!(
            !Page::parse(json!({"Items":[]}), 1)
                .unwrap()
                .is_known_empty()
        );
        assert!(
            !Page::parse(json!({"Items":[{"Id":"a"}], "TotalRecordCount":0}), 1)
                .unwrap()
                .is_known_empty()
        );
        assert!(
            Page::parse(json!({"Items":[], "TotalRecordCount":0}), 1)
                .unwrap()
                .is_known_empty()
        );
        let page = Page::parse(
            json!({"Items":[{"Id":"a","MediaSources":[{"Id":"../bad"}]}]}),
            1,
        )
        .unwrap();
        assert!(page.items()[0].sources()[0].id().is_none());
    }
}
