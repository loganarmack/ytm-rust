use serde::Deserialize;

#[derive(Debug, Clone)]
pub struct SkipSegment {
    pub start_secs: f64,
    pub end_secs: f64,
    pub category: String,
}

#[derive(Deserialize)]
struct ApiSegment {
    segment: [f64; 2],
    category: String,
}

pub async fn fetch_skip_segments(http: &reqwest::Client, video_id: &str) -> Vec<SkipSegment> {
    let url = format!(
        "https://sponsor.ajay.app/api/skipSegments?videoID={video_id}&categories=[\"sponsor\",\"selfpromo\",\"interaction\",\"intro\",\"outro\",\"music_offtopic\"]"
    );

    let Ok(resp) = http
        .get(&url)
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
    else {
        return Vec::new();
    };

    if !resp.status().is_success() {
        return Vec::new();
    }

    let Ok(items) = resp.json::<Vec<ApiSegment>>().await else {
        return Vec::new();
    };

    items
        .into_iter()
        .filter(|s| s.segment[1] > s.segment[0])
        .map(|s| SkipSegment {
            start_secs: s.segment[0],
            end_secs: s.segment[1],
            category: s.category,
        })
        .collect()
}
