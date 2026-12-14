use serde_json::Value;

use super::types::{
    AlbumSummary, ArtistRef, ArtistSummary, AlbumRef, BrowseItem, BrowsePage, BrowseShelf,
    LikeStatus, LyricsData, NextUpResult, PlaylistSummary, Track, VideoSegment, VideoSource,
};

pub fn parse_duration_secs(text: &str) -> Option<u64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    match parts.as_slice() {
        [m, s] => {
            let m: u64 = m.parse().ok()?;
            let s: u64 = s.parse().ok()?;
            Some(m * 60 + s)
        }
        [h, m, s] => {
            let h: u64 = h.parse().ok()?;
            let m: u64 = m.parse().ok()?;
            let s: u64 = s.parse().ok()?;
            Some(h * 3600 + m * 60 + s)
        }
        _ => None,
    }
}

pub fn format_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn runs_text(val: &Value) -> Option<String> {
    if let Some(s) = val.get("simpleText").and_then(Value::as_str) {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let runs = val.get("runs")?.as_array()?;
    let mut out = String::new();
    for r in runs {
        if let Some(t) = r.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn pick_thumbnail(val: &Value, prefer_large: bool) -> Option<String> {
    let thumbs = val
        .get("thumbnails")
        .or_else(|| val.pointer("/thumbnail/thumbnails"))
        .or_else(|| val.pointer("/musicThumbnailRenderer/thumbnail/thumbnails"))
        .or_else(|| val.pointer("/croppedSquareThumbnailRenderer/thumbnail/thumbnails"))
        .and_then(Value::as_array)?;

    if thumbs.is_empty() {
        return None;
    }

    let target_width = if prefer_large { 544 } else { 226 };
    let mut best: Option<(&str, i64)> = None;
    for t in thumbs {
        let Some(url) = t.get("url").and_then(Value::as_str) else {
            continue;
        };
        let w = t.get("width").and_then(Value::as_i64).unwrap_or(120);
        let diff = (w - target_width).abs();
        match best {
            None => best = Some((url, diff)),
            Some((_, best_diff)) if diff < best_diff => best = Some((url, diff)),
            _ => {}
        }
    }

    best.map(|(u, _)| {
        if u.starts_with("//") {
            format!("https:{u}")
        } else {
            u.to_string()
        }
    })
}

fn page_type(nav: &Value) -> Option<&str> {
    nav.pointer(
        "/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType",
    )
    .and_then(Value::as_str)
}

fn extract_like_status(renderer: &Value) -> LikeStatus {
    // Check topLevelButtons or menu items
    if let Some(status) = renderer
        .pointer("/menu/menuRenderer/topLevelButtons/0/likeButtonRenderer/likeStatus")
        .and_then(Value::as_str)
    {
        return match status {
            "LIKE" => LikeStatus::Like,
            "DISLIKE" => LikeStatus::Dislike,
            _ => LikeStatus::Indifferent,
        };
    }
    if let Some(items) = renderer
        .pointer("/menu/menuRenderer/items")
        .and_then(Value::as_array)
    {
        for item in items {
            if let Some(toggle) = item.get("toggleMenuServiceItemRenderer") {
                if let Some(status) = toggle
                    .pointer("/defaultServiceEndpoint/likeEndpoint/status")
                    .and_then(Value::as_str)
                {
                    // If default action is INDIFFERENT (remove like), it's currently liked
                    if status == "INDIFFERENT" {
                        let icon = toggle
                            .pointer("/defaultIcon/iconType")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if icon.contains("LIKE") {
                            return LikeStatus::Like;
                        }
                    }
                }
            }
        }
    }
    LikeStatus::Indifferent
}

fn has_explicit_badge(renderer: &Value) -> bool {
    renderer
        .get("badges")
        .and_then(Value::as_array)
        .map(|badges| {
            badges.iter().any(|b| {
                b.pointer("/musicInlineBadgeRenderer/icon/iconType")
                    .and_then(Value::as_str)
                    == Some("MUSIC_EXPLICIT_BADGE")
            })
        })
        .unwrap_or(false)
}

fn parse_runs_metadata(runs: &[Value]) -> (Vec<ArtistRef>, Option<AlbumRef>, Option<String>) {
    let mut artists = Vec::new();
    let mut album: Option<AlbumRef> = None;
    let mut duration_text: Option<String> = None;
    let mut fallback_artist_candidates: Vec<String> = Vec::new();

    for r in runs {
        let Some(text) = r.get("text").and_then(Value::as_str) else {
            continue;
        };
        let t = text.trim();
        if t.is_empty() || t == "•" || t == "," || t == "&" {
            continue;
        }

        if let Some(nav) = r.get("navigationEndpoint") {
            let browse_id = nav
                .pointer("/browseEndpoint/browseId")
                .and_then(Value::as_str)
                .map(str::to_string);
            match page_type(nav) {
                Some("MUSIC_PAGE_TYPE_ARTIST") | Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => {
                    artists.push(ArtistRef {
                        name: t.to_string(),
                        browse_id,
                    });
                }
                Some("MUSIC_PAGE_TYPE_ALBUM") => {
                    album = Some(AlbumRef {
                        title: t.to_string(),
                        browse_id,
                    });
                }
                _ => {
                    if let Some(bid) = browse_id {
                        if bid.starts_with("UC") {
                            artists.push(ArtistRef {
                                name: t.to_string(),
                                browse_id: Some(bid),
                            });
                        } else if bid.starts_with("MPREb_") {
                            album = Some(AlbumRef {
                                title: t.to_string(),
                                browse_id: Some(bid),
                            });
                        }
                    }
                }
            }
        } else if parse_duration_secs(t).is_some() {
            duration_text = Some(t.to_string());
        } else if !matches!(
            t,
            "Song" | "Video" | "Album" | "Single" | "EP" | "Playlist" | "Artist"
        ) && !t.ends_with("plays")
            && !t.ends_with("views")
        {
            fallback_artist_candidates.push(t.to_string());
        }
    }

    if artists.is_empty() && !fallback_artist_candidates.is_empty() {
        artists.push(ArtistRef {
            name: fallback_artist_candidates.remove(0),
            browse_id: None,
        });
    }

    (artists, album, duration_text)
}

pub fn parse_responsive_list_item(renderer: &Value) -> Option<BrowseItem> {
    let flex_cols = renderer.get("flexColumns")?.as_array()?;
    let col0_text = flex_cols
        .first()
        .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|r| r.get("text"));

    let title = col0_text.and_then(runs_text)?;
    let thumb = renderer.get("thumbnail").and_then(|t| pick_thumbnail(t, false));

    let video_id = renderer
        .pointer("/playlistItemData/videoId")
        .and_then(Value::as_str)
        .or_else(|| {
            renderer
                .pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            col0_text.and_then(|t| {
                t.pointer("/runs/0/navigationEndpoint/watchEndpoint/videoId")
                    .and_then(Value::as_str)
            })
        })
        .or_else(|| {
            renderer
                .pointer("/navigationEndpoint/watchEndpoint/videoId")
                .and_then(Value::as_str)
        });

    if let Some(vid) = video_id {
        let mut all_artists = Vec::new();
        let mut found_album = None;
        let mut duration_text = None;

        for col in flex_cols.iter().skip(1) {
            if let Some(runs) = col
                .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
                .and_then(Value::as_array)
            {
                let (artists, album, dur) = parse_runs_metadata(runs);
                if all_artists.is_empty() {
                    all_artists = artists;
                }
                if found_album.is_none() {
                    found_album = album;
                }
                if duration_text.is_none() {
                    duration_text = dur;
                }
            }
        }

        if duration_text.is_none() {
            duration_text = renderer
                .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text")
                .and_then(runs_text);
        }

        let duration_secs = duration_text.as_deref().and_then(parse_duration_secs);
        let playlist_id = renderer
            .pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/playlistId")
            .and_then(Value::as_str)
            .or_else(|| {
                col0_text.and_then(|t| {
                    t.pointer("/runs/0/navigationEndpoint/watchEndpoint/playlistId")
                        .and_then(Value::as_str)
                })
            })
            .map(str::to_string);
        let set_video_id = renderer
            .pointer("/playlistItemData/playlistSetVideoId")
            .and_then(Value::as_str)
            .map(str::to_string);

        return Some(BrowseItem::Track(Track {
            video_id: vid.to_string(),
            title,
            artists: all_artists,
            album: found_album,
            duration_secs,
            duration_text,
            thumbnail_url: thumb,
            playlist_id,
            set_video_id,
            like_status: extract_like_status(renderer),
            is_explicit: has_explicit_badge(renderer),
        }));
    }

    // Otherwise check browseEndpoint for Album / Artist / Playlist
    let nav = renderer
        .get("navigationEndpoint")
        .or_else(|| col0_text.and_then(|t| t.pointer("/runs/0/navigationEndpoint")))?;
    let browse_id = nav
        .pointer("/browseEndpoint/browseId")
        .and_then(Value::as_str)?
        .to_string();

    let subtitle = flex_cols
        .get(1)
        .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text"))
        .and_then(runs_text);

    match page_type(nav) {
        Some("MUSIC_PAGE_TYPE_ALBUM") => Some(BrowseItem::Album(AlbumSummary {
            browse_id,
            title,
            artist: subtitle,
            year: None,
            thumbnail_url: thumb,
        })),
        Some("MUSIC_PAGE_TYPE_ARTIST") | Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => {
            Some(BrowseItem::Artist(ArtistSummary {
                browse_id,
                name: title,
                subtitle,
                thumbnail_url: thumb,
            }))
        }
        Some("MUSIC_PAGE_TYPE_PLAYLIST") => Some(BrowseItem::Playlist(PlaylistSummary {
            playlist_id: browse_id.trim_start_matches("VL").to_string(),
            browse_id,
            title,
            subtitle,
            thumbnail_url: thumb,
            track_count_text: None,
        })),
        _ => None,
    }
}

pub fn parse_two_row_item(renderer: &Value) -> Option<BrowseItem> {
    let title = renderer.get("title").and_then(runs_text)?;
    let subtitle = renderer.get("subtitle").and_then(runs_text);
    let thumb = renderer
        .get("thumbnailRenderer")
        .and_then(|t| pick_thumbnail(t, false));
    let nav = renderer.get("navigationEndpoint")?;

    if let Some(vid) = nav.pointer("/watchEndpoint/videoId").and_then(Value::as_str) {
        let mut artists = Vec::new();
        let mut album = None;
        if let Some(runs) = renderer.pointer("/subtitle/runs").and_then(Value::as_array) {
            let (a, alb, _) = parse_runs_metadata(runs);
            artists = a;
            album = alb;
        }
        let playlist_id = nav
            .pointer("/watchEndpoint/playlistId")
            .and_then(Value::as_str)
            .map(str::to_string);

        return Some(BrowseItem::Track(Track {
            video_id: vid.to_string(),
            title,
            artists,
            album,
            duration_secs: None,
            duration_text: None,
            thumbnail_url: thumb,
            playlist_id,
            set_video_id: None,
            like_status: extract_like_status(renderer),
            is_explicit: has_explicit_badge(renderer),
        }));
    }

    let browse_id = nav
        .pointer("/browseEndpoint/browseId")
        .and_then(Value::as_str)?
        .to_string();

    match page_type(nav) {
        Some("MUSIC_PAGE_TYPE_ALBUM") => Some(BrowseItem::Album(AlbumSummary {
            browse_id,
            title,
            artist: subtitle,
            year: None,
            thumbnail_url: thumb,
        })),
        Some("MUSIC_PAGE_TYPE_ARTIST") | Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => {
            Some(BrowseItem::Artist(ArtistSummary {
                browse_id,
                name: title,
                subtitle,
                thumbnail_url: thumb,
            }))
        }
        Some("MUSIC_PAGE_TYPE_PLAYLIST") => Some(BrowseItem::Playlist(PlaylistSummary {
            playlist_id: browse_id.trim_start_matches("VL").to_string(),
            browse_id,
            title,
            subtitle,
            thumbnail_url: thumb,
            track_count_text: None,
        })),
        _ => {
            if browse_id.starts_with("VL") || browse_id.starts_with("LM") {
                Some(BrowseItem::Playlist(PlaylistSummary {
                    playlist_id: browse_id.trim_start_matches("VL").to_string(),
                    browse_id,
                    title,
                    subtitle,
                    thumbnail_url: thumb,
                    track_count_text: None,
                }))
            } else if browse_id.starts_with("MPREb_") {
                Some(BrowseItem::Album(AlbumSummary {
                    browse_id,
                    title,
                    artist: subtitle,
                    year: None,
                    thumbnail_url: thumb,
                }))
            } else {
                None
            }
        }
    }
}

fn extract_continuation_token(container: &Value) -> Option<String> {
    container
        .pointer("/continuations/0/nextContinuationData/continuation")
        .and_then(Value::as_str)
        .or_else(|| {
            container
                .pointer("/continuations/0/reloadContinuationData/continuation")
                .and_then(Value::as_str)
        })
        .map(str::to_string)
}

fn parse_item_value(item: &Value) -> Option<BrowseItem> {
    if let Some(r) = item.get("musicResponsiveListItemRenderer") {
        return parse_responsive_list_item(r);
    }
    if let Some(r) = item.get("musicTwoRowItemRenderer") {
        return parse_two_row_item(r);
    }
    None
}

fn parse_shelf_into(shelf: &Value, page: &mut BrowsePage, default_title: &str) {
    if let Some(carousel) = shelf.get("musicCarouselShelfRenderer") {
        let title = carousel
            .pointer("/header/musicCarouselShelfBasicHeaderRenderer/title")
            .and_then(runs_text)
            .unwrap_or_else(|| default_title.to_string());
        let mut items = Vec::new();
        if let Some(contents) = carousel.get("contents").and_then(Value::as_array) {
            for c in contents {
                if let Some(item) = parse_item_value(c) {
                    items.push(item);
                }
            }
        }
        if !items.is_empty() {
            page.shelves.push(BrowseShelf { title, items });
        }
        return;
    }

    if let Some(grid) = shelf.get("gridRenderer") {
        let title = grid
            .pointer("/header/gridHeaderRenderer/title")
            .and_then(runs_text)
            .unwrap_or_else(|| default_title.to_string());
        let mut items = Vec::new();
        if let Some(contents) = grid.get("items").and_then(Value::as_array) {
            for c in contents {
                if let Some(item) = parse_item_value(c) {
                    items.push(item);
                }
            }
        }
        if page.continuation.is_none() {
            page.continuation = extract_continuation_token(grid);
        }
        if !items.is_empty() {
            page.shelves.push(BrowseShelf { title, items });
        }
        return;
    }

    if let Some(ms) = shelf
        .get("musicShelfRenderer")
        .or_else(|| shelf.get("musicPlaylistShelfRenderer"))
    {
        let title = ms
            .get("title")
            .and_then(runs_text)
            .unwrap_or_else(|| default_title.to_string());
        if page.playlist_id.is_none() {
            page.playlist_id = ms
                .get("playlistId")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        if page.continuation.is_none() {
            page.continuation = extract_continuation_token(ms);
        }
        let mut items = Vec::new();
        if let Some(contents) = ms.get("contents").and_then(Value::as_array) {
            for c in contents {
                if let Some(item) = parse_item_value(c) {
                    if let BrowseItem::Track(ref t) = item {
                        page.tracks.push(t.clone());
                    }
                    items.push(item);
                } else if let Some(cont) = c
                    .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                    .and_then(Value::as_str)
                {
                    page.continuation = Some(cont.to_string());
                }
            }
        }
        if !items.is_empty() {
            page.shelves.push(BrowseShelf { title, items });
        }
    }
}

fn parse_header_into(val: &Value, page: &mut BrowsePage) {
    // Playlists the account owns wrap the normal header in an editable one.
    if let Some(inner) = val.pointer("/musicEditablePlaylistDetailHeaderRenderer/header") {
        parse_header_into(inner, page);
    }
    if let Some(hdr) = val
        .get("musicDetailHeaderRenderer")
        .or_else(|| val.get("musicResponsiveHeaderRenderer"))
        .or_else(|| val.get("musicImmersiveHeaderRenderer"))
        .or_else(|| val.get("musicVisualHeaderRenderer"))
    {
        if page.title.is_none() {
            page.title = hdr.get("title").and_then(runs_text);
        }
        if page.subtitle.is_none() {
            page.subtitle = hdr
                .get("subtitle")
                .and_then(runs_text)
                .or_else(|| hdr.get("secondSubtitle").and_then(runs_text));
        }
        if page.description.is_none() {
            page.description = hdr
                .get("description")
                .and_then(runs_text)
                .or_else(|| {
                    hdr.pointer("/description/musicDescriptionShelfRenderer/description")
                        .and_then(runs_text)
                });
        }
        if page.thumbnail_url.is_none() {
            page.thumbnail_url = hdr
                .get("thumbnail")
                .and_then(|t| pick_thumbnail(t, true))
                .or_else(|| {
                    hdr.pointer("/foregroundThumbnail")
                        .and_then(|t| pick_thumbnail(t, true))
                });
        }
    }
}

pub fn parse_browse_response(root: &Value) -> BrowsePage {
    let mut page = parse_browse_response_inner(root);
    fill_from_album_header(root, &mut page);
    page
}

/// The first `musicResponsiveHeaderRenderer` anywhere in the response.
fn find_responsive_header(v: &Value) -> Option<&Value> {
    match v {
        Value::Object(map) => map.get("musicResponsiveHeaderRenderer").or_else(|| map.values().find_map(find_responsive_header)),
        Value::Array(items) => items.iter().find_map(find_responsive_header),
        _ => None,
    }
}

/// Album pages name the artist and carry the cover once, in the header; the
/// song rows have neither. Copy them onto songs that lack them, and put the
/// artist in the subtitle ("Single • Artist • 2026").
fn fill_from_album_header(root: &Value, page: &mut BrowsePage) {
    let Some(hdr) = find_responsive_header(root) else { return };
    let artists: Vec<ArtistRef> = hdr
        .pointer("/straplineTextOne/runs")
        .and_then(Value::as_array)
        .map(|runs| {
            runs.iter()
                .filter_map(|run| {
                    let name = run.get("text").and_then(Value::as_str)?.trim();
                    let browse_id = run
                        .pointer("/navigationEndpoint/browseEndpoint/browseId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    // Separators (" & ", ", ") have no link; keep linked names
                    // and any plain run that isn't just punctuation.
                    let is_sep = browse_id.is_none() && name.chars().all(|c| !c.is_alphanumeric());
                    (!name.is_empty() && !is_sep).then(|| ArtistRef { name: name.to_string(), browse_id })
                })
                .collect()
        })
        .unwrap_or_default();
    let is_album = root
        .pointer("/microformat/microformatDataRenderer/urlCanonical")
        .and_then(Value::as_str)
        .is_some_and(|u| u.contains("/playlist?list=OLAK") || u.contains("/browse/MPRE"))
        || hdr.pointer("/subtitle/runs/0/text").and_then(Value::as_str).is_some_and(|t| {
            matches!(t, "Album" | "Single" | "EP")
        });
    if !is_album {
        return;
    }
    let cover = page.thumbnail_url.clone();
    for t in &mut page.tracks {
        if t.artists.is_empty() {
            t.artists = artists.clone();
        }
        if t.thumbnail_url.is_none() {
            t.thumbnail_url = cover.clone();
        }
    }
    for shelf in &mut page.shelves {
        for item in &mut shelf.items {
            if let BrowseItem::Track(t) = item {
                if t.artists.is_empty() {
                    t.artists = artists.clone();
                }
                if t.thumbnail_url.is_none() {
                    t.thumbnail_url = cover.clone();
                }
            }
        }
    }
    if !artists.is_empty() {
        let names = artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
        page.subtitle = Some(match page.subtitle.take() {
            Some(sub) => match sub.split_once(" • ") {
                Some((kind, rest)) => format!("{kind} • {names} • {rest}"),
                None => format!("{sub} • {names}"),
            },
            None => names,
        });
    }
}

fn parse_browse_response_inner(root: &Value) -> BrowsePage {
    let mut page = BrowsePage::default();

    if let Some(hdr) = root.get("header") {
        parse_header_into(hdr, &mut page);
    }

    // Handle continuation responses
    if let Some(cont) = root.get("continuationContents") {
        if let Some(ms) = cont
            .get("musicPlaylistShelfContinuation")
            .or_else(|| cont.get("musicShelfContinuation"))
        {
            page.continuation = extract_continuation_token(ms);
            if let Some(contents) = ms.get("contents").and_then(Value::as_array) {
                let mut items = Vec::new();
                for c in contents {
                    if let Some(item) = parse_item_value(c) {
                        if let BrowseItem::Track(ref t) = item {
                            page.tracks.push(t.clone());
                        }
                        items.push(item);
                    }
                }
                if !items.is_empty() {
                    page.shelves.push(BrowseShelf {
                        title: "More".to_string(),
                        items,
                    });
                }
            }
            return page;
        }
        if let Some(sl) = cont.get("sectionListContinuation") {
            page.continuation = extract_continuation_token(sl);
            if let Some(contents) = sl.get("contents").and_then(Value::as_array) {
                for s in contents {
                    parse_shelf_into(s, &mut page, "More");
                }
            }
            return page;
        }
        if let Some(gc) = cont.get("gridContinuation") {
            page.continuation = extract_continuation_token(gc);
            if let Some(items_arr) = gc.get("items").and_then(Value::as_array) {
                let items: Vec<_> = items_arr.iter().filter_map(parse_item_value).collect();
                if !items.is_empty() {
                    page.shelves.push(BrowseShelf {
                        title: "More".to_string(),
                        items,
                    });
                }
            }
            return page;
        }
    }

    // Modern `onResponseReceivedActions` continuations
    if let Some(actions) = root
        .get("onResponseReceivedActions")
        .and_then(Value::as_array)
    {
        for act in actions {
            if let Some(items_arr) = act
                .pointer("/appendContinuationItemsAction/continuationItems")
                .and_then(Value::as_array)
            {
                let mut items = Vec::new();
                for c in items_arr {
                    if let Some(item) = parse_item_value(c) {
                        if let BrowseItem::Track(ref t) = item {
                            page.tracks.push(t.clone());
                        }
                        items.push(item);
                    } else if let Some(tok) = c
                        .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                        .and_then(Value::as_str)
                    {
                        page.continuation = Some(tok.to_string());
                    }
                }
                if !items.is_empty() {
                    page.shelves.push(BrowseShelf {
                        title: "More".to_string(),
                        items,
                    });
                }
            }
        }
        if !page.shelves.is_empty() || !page.tracks.is_empty() {
            return page;
        }
    }

    // Standard singleColumnBrowseResultsRenderer or twoColumnBrowseResultsRenderer
    let single_tabs = root
        .pointer("/contents/singleColumnBrowseResultsRenderer/tabs")
        .and_then(Value::as_array);
    let two_col = root.pointer("/contents/twoColumnBrowseResultsRenderer");

    if let Some(tc) = two_col {
        if let Some(sec_list) = tc
            .pointer("/tabs/0/tabRenderer/content/sectionListRenderer/contents")
            .and_then(Value::as_array)
        {
            for entry in sec_list {
                parse_header_into(entry, &mut page);
                parse_shelf_into(entry, &mut page, "Tracks");
            }
        }
        if let Some(sec_contents) = tc
            .pointer("/secondaryContents/sectionListRenderer/contents")
            .and_then(Value::as_array)
        {
            for entry in sec_contents {
                parse_shelf_into(entry, &mut page, "Tracks");
            }
        }
    } else if let Some(tabs) = single_tabs {
        if let Some(sl) = tabs
            .first()
            .and_then(|t| t.pointer("/tabRenderer/content/sectionListRenderer"))
        {
            if page.continuation.is_none() {
                page.continuation = extract_continuation_token(sl);
            }
            if let Some(contents) = sl.get("contents").and_then(Value::as_array) {
                for entry in contents {
                    parse_header_into(entry, &mut page);
                    parse_shelf_into(entry, &mut page, "Items");
                }
            }
        }
    }

    // Search results live under tabbedSearchResultsRenderer
    if let Some(search_tabs) = root
        .pointer("/contents/tabbedSearchResultsRenderer/tabs")
        .and_then(Value::as_array)
    {
        if let Some(sl) = search_tabs
            .first()
            .and_then(|t| t.pointer("/tabRenderer/content/sectionListRenderer"))
        {
            if page.continuation.is_none() {
                page.continuation = extract_continuation_token(sl);
            }
            if let Some(contents) = sl.get("contents").and_then(Value::as_array) {
                for entry in contents {
                    // Handle top result card (`musicCardShelfRenderer`)
                    if let Some(card) = entry.get("musicCardShelfRenderer") {
                        let card_title = card.get("title").and_then(runs_text);
                        let card_thumb = card
                            .get("thumbnail")
                            .and_then(|t| pick_thumbnail(t, false));
                        let mut top_items = Vec::new();
                        if let Some(vid) = card
                            .pointer("/onTap/watchEndpoint/videoId")
                            .and_then(Value::as_str)
                        {
                            let mut artists = Vec::new();
                            if let Some(runs) =
                                card.pointer("/subtitle/runs").and_then(Value::as_array)
                            {
                                let (a, _, _) = parse_runs_metadata(runs);
                                artists = a;
                            }
                            top_items.push(BrowseItem::Track(Track {
                                video_id: vid.to_string(),
                                title: card_title.unwrap_or_else(|| "Top Result".to_string()),
                                artists,
                                album: None,
                                duration_secs: None,
                                duration_text: None,
                                thumbnail_url: card_thumb,
                                playlist_id: card
                                    .pointer("/onTap/watchEndpoint/playlistId")
                                    .and_then(Value::as_str)
                                    .map(str::to_string),
                                set_video_id: None,
                                like_status: LikeStatus::Indifferent,
                                is_explicit: false,
                            }));
                        }
                        // An artist top result: show the artist as a card and
                        // credit them on the card's tracks (which omit artists).
                        let card_artist = card
                            .pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId")
                            .and_then(Value::as_str)
                            .filter(|id| id.starts_with("UC"))
                            .map(|id| ArtistSummary {
                                browse_id: id.to_string(),
                                name: card.get("title").and_then(runs_text).unwrap_or_default(),
                                subtitle: card.get("subtitle").and_then(runs_text),
                                thumbnail_url: card
                                    .get("thumbnail")
                                    .and_then(|t| pick_thumbnail(t, true)),
                            });
                        if let Some(contents) = card.get("contents").and_then(Value::as_array) {
                            for c in contents {
                                if let Some(mut it) = parse_item_value(c) {
                                    if let (BrowseItem::Track(t), Some(a)) = (&mut it, &card_artist) {
                                        if t.artists.is_empty() {
                                            t.artists.push(ArtistRef {
                                                name: a.name.clone(),
                                                browse_id: Some(a.browse_id.clone()),
                                            });
                                        }
                                    }
                                    top_items.push(it);
                                }
                            }
                        }
                        if let Some(a) = card_artist {
                            page.shelves.push(BrowseShelf {
                                title: "Top result".to_string(),
                                items: vec![BrowseItem::Artist(a)],
                            });
                        }
                        if !top_items.is_empty() {
                            page.shelves.push(BrowseShelf {
                                title: "Top songs".to_string(),
                                items: top_items,
                            });
                        }
                    } else if let Some(contents) = entry
                        .pointer("/itemSectionRenderer/contents")
                        .and_then(Value::as_array)
                    {
                        // Newer layout: a flat run of single-item sections.
                        // Group them so songs list as rows and the rest as cards.
                        for c in contents {
                            let Some(it) = parse_item_value(c) else { continue };
                            let title = match it {
                                BrowseItem::Track(_) => "Songs & videos",
                                _ => "Albums, artists & playlists",
                            };
                            match page.shelves.iter_mut().find(|s| s.title == title) {
                                Some(shelf) => shelf.items.push(it),
                                None => page.shelves.push(BrowseShelf {
                                    title: title.to_string(),
                                    items: vec![it],
                                }),
                            }
                        }
                    } else {
                        parse_shelf_into(entry, &mut page, "Results");
                    }
                }
            }
        }
    }

    page
}

pub fn parse_next_response(root: &Value) -> NextUpResult {
    let mut tracks = Vec::new();
    let mut lyrics_browse_id = None;

    let Some(tabs) = root
        .pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")
        .and_then(Value::as_array)
    else {
        return NextUpResult {
            tracks,
            lyrics_browse_id,
        };
    };

    for tab in tabs {
        if let Some(queue_items) = tab
            .pointer("/tabRenderer/content/musicQueueRenderer/content/playlistPanelRenderer/contents")
            .and_then(Value::as_array)
        {
            for entry in queue_items {
                let renderer = entry
                    .get("playlistPanelVideoRenderer")
                    .or_else(|| {
                        entry.pointer(
                            "/playlistPanelVideoWrapperRenderer/primaryRenderer/playlistPanelVideoRenderer",
                        )
                    });
                let Some(r) = renderer else {
                    continue;
                };
                let Some(video_id) = r.get("videoId").and_then(Value::as_str) else {
                    continue;
                };
                let title = r
                    .get("title")
                    .and_then(runs_text)
                    .unwrap_or_else(|| "Unknown Track".to_string());
                let (artists, album, _) = r
                    .pointer("/longBylineText/runs")
                    .and_then(Value::as_array)
                    .map(|runs| parse_runs_metadata(runs))
                    .unwrap_or_default();
                let duration_text = r.get("lengthText").and_then(runs_text);
                let duration_secs = duration_text.as_deref().and_then(parse_duration_secs);
                let thumbnail_url = r
                    .get("thumbnail")
                    .and_then(|t| pick_thumbnail(t, false));
                let playlist_id = r
                    .pointer("/navigationEndpoint/watchEndpoint/playlistId")
                    .and_then(Value::as_str)
                    .map(str::to_string);

                tracks.push(Track {
                    video_id: video_id.to_string(),
                    title,
                    artists,
                    album,
                    duration_secs,
                    duration_text,
                    thumbnail_url,
                    playlist_id,
                    set_video_id: r
                        .get("playlistSetVideoId")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    like_status: LikeStatus::Indifferent,
                    is_explicit: has_explicit_badge(r),
                });
            }
        }

        // Check for Lyrics tab endpoint
        if let Some(title) = tab.pointer("/tabRenderer/title").and_then(Value::as_str) {
            if title.eq_ignore_ascii_case("lyrics") {
                if let Some(bid) = tab
                    .pointer("/tabRenderer/endpoint/browseEndpoint/browseId")
                    .and_then(Value::as_str)
                {
                    lyrics_browse_id = Some(bid.to_string());
                }
            }
        }
    }

    NextUpResult {
        tracks,
        lyrics_browse_id,
    }
}

/// Time-synced lyrics (as served to the Android YouTube Music app).
fn parse_timed_lyrics(model: &Value) -> Option<LyricsData> {
    let data = model.pointer("/lyricsData/timedLyricsData")?.as_array()?;
    let mut lines = Vec::new();
    let mut times = Vec::new();
    for l in data {
        let text = l.get("lyricLine").and_then(Value::as_str).unwrap_or("").to_string();
        let start = l.pointer("/cueRange/startTimeMilliseconds").and_then(|v| {
            v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })?;
        lines.push(text);
        times.push(start);
    }
    if lines.is_empty() {
        return None;
    }
    let source = model
        .pointer("/lyricsData/sourceMessage")
        .and_then(|v| v.as_str().map(str::to_string).or_else(|| runs_text(v)));
    Some(LyricsData { lines, source, times_ms: Some(times) })
}

pub fn parse_lyrics_response(root: &Value) -> Option<LyricsData> {
    if let Some(model) = root.pointer("/contents/elementRenderer/newElement/type/componentType/model/timedLyricsModel") {
        if let Some(l) = parse_timed_lyrics(model) {
            return Some(l);
        }
    }
    if let Some(contents) = root
        .pointer("/contents/sectionListRenderer/contents")
        .and_then(Value::as_array)
    {
        for entry in contents {
            if let Some(shelf) = entry.get("musicDescriptionShelfRenderer") {
                if let Some(desc) = shelf.get("description").and_then(runs_text) {
                    let source = shelf.get("footer").and_then(runs_text);
                    let lines = desc.lines().map(str::to_string).collect();
                    return Some(LyricsData { lines, source, times_ms: None });
                }
            }
            if let Some(model) = entry.pointer("/elementRenderer/newElement/type/componentType/model/timedLyricsModel") {
                if let Some(l) = parse_timed_lyrics(model) {
                    return Some(l);
                }
            }
        }
    }
    None
}

pub fn parse_search_suggestions(root: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(contents) = root.get("contents").and_then(Value::as_array) else {
        return out;
    };
    for sec in contents {
        let Some(items) = sec
            .pointer("/searchSuggestionsSectionRenderer/contents")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in items {
            if let Some(text) = item
                .pointer("/searchSuggestionRenderer/suggestion")
                .and_then(runs_text)
            {
                out.push(text);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_track_from_responsive_item() {
        let val = json!({
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": {
                            "runs": [{"text": "Midnight City", "navigationEndpoint": {"watchEndpoint": {"videoId": "dX3k_QDnzHE", "playlistId": "RDAMVMdX3k_QDnzHE"}}}]
                        }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": {
                            "runs": [
                                {"text": "M83", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC123", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ARTIST"}}}}},
                                {"text": " • "},
                                {"text": "Hurry Up, We're Dreaming", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_abc", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ALBUM"}}}}},
                                {"text": " • "},
                                {"text": "4:03"}
                            ]
                        }
                    }
                }
            ],
            "thumbnail": {
                "musicThumbnailRenderer": {
                    "thumbnail": {
                        "thumbnails": [
                            {"url": "https://example.com/60.jpg", "width": 60, "height": 60},
                            {"url": "https://example.com/226.jpg", "width": 226, "height": 226}
                        ]
                    }
                }
            }
        });

        let item = parse_responsive_list_item(&val).expect("parsed track");
        let BrowseItem::Track(t) = item else {
            panic!("expected Track");
        };
        assert_eq!(t.video_id, "dX3k_QDnzHE");
        assert_eq!(t.title, "Midnight City");
        assert_eq!(t.artists_display(), "M83");
        assert_eq!(t.album.as_ref().unwrap().title, "Hurry Up, We're Dreaming");
        assert_eq!(t.duration_secs, Some(243));
        assert_eq!(t.thumbnail_url.as_deref(), Some("https://example.com/226.jpg"));
    }

    #[test]
    fn parses_two_column_playlist_response() {
        let val = json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [{
                                        "musicResponsiveHeaderRenderer": {
                                            "title": {"runs": [{"text": "Liked Music"}]},
                                            "subtitle": {"runs": [{"text": "Auto playlist"}]}
                                        }
                                    }]
                                }
                            }
                        }
                    }],
                    "secondaryContents": {
                        "sectionListRenderer": {
                            "contents": [{
                                "musicPlaylistShelfRenderer": {
                                    "playlistId": "LM",
                                    "contents": [{
                                        "musicResponsiveListItemRenderer": {
                                            "playlistItemData": {"videoId": "abc12345678", "playlistSetVideoId": "SET1"},
                                            "flexColumns": [
                                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Track One"}]}}},
                                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist A"}]}}}
                                            ],
                                            "fixedColumns": [
                                                {"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:15"}]}}}
                                            ]
                                        }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }
        });

        let page = parse_browse_response(&val);
        assert_eq!(page.title.as_deref(), Some("Liked Music"));
        assert_eq!(page.playlist_id.as_deref(), Some("LM"));
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(page.tracks[0].video_id, "abc12345678");
        assert_eq!(page.tracks[0].duration_secs, Some(195));
    }
}

/// The watch-page ("next") entry for `video_id`: its linked artists and album.
pub fn parse_watch_links(root: &Value, video_id: &str) -> (Vec<ArtistRef>, Option<AlbumRef>) {
    fn find<'a>(v: &'a Value, vid: &str) -> Option<&'a Value> {
        match v {
            Value::Object(map) => {
                if let Some(r) = map.get("playlistPanelVideoRenderer") {
                    if r.get("videoId").and_then(Value::as_str) == Some(vid) {
                        return Some(r);
                    }
                }
                map.values().find_map(|x| find(x, vid))
            }
            Value::Array(items) => items.iter().find_map(|x| find(x, vid)),
            _ => None,
        }
    }
    let Some(r) = find(root, video_id) else { return (Vec::new(), None) };
    let mut artists = Vec::new();
    let mut album = None;
    for run in r.pointer("/longBylineText/runs").and_then(Value::as_array).into_iter().flatten() {
        let (Some(text), Some(id)) = (
            run.get("text").and_then(Value::as_str),
            run.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str),
        ) else {
            continue;
        };
        match run.get("navigationEndpoint").and_then(page_type_of_endpoint) {
            Some("MUSIC_PAGE_TYPE_ARTIST") | Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => {
                artists.push(ArtistRef { name: text.to_string(), browse_id: Some(id.to_string()) })
            }
            Some("MUSIC_PAGE_TYPE_ALBUM") => {
                album = Some(AlbumRef { title: text.to_string(), browse_id: Some(id.to_string()) })
            }
            _ => {}
        }
    }
    (artists, album)
}

fn page_type_of_endpoint(nav: &Value) -> Option<&str> {
    nav.get("browseEndpoint").and_then(page_type)
}

fn music_video_type(r: &Value) -> Option<&str> {
    r.pointer("/navigationEndpoint/watchEndpoint/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType")
        .and_then(Value::as_str)
}

fn is_real_video(kind: Option<&str>) -> bool {
    matches!(
        kind,
        Some("MUSIC_VIDEO_TYPE_OMV") | Some("MUSIC_VIDEO_TYPE_UGC") | Some("MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC")
    )
}

/// The music video to show for `video_id`: itself when it is a video,
/// else its linked video (signed-in watch pages carry it, with timings).
pub fn parse_watch_video(root: &Value, video_id: &str) -> Option<VideoSource> {
    fn find_wrapper<'a>(v: &'a Value, vid: &str) -> Option<&'a Value> {
        match v {
            Value::Object(map) => {
                if let Some(w) = map.get("playlistPanelVideoWrapperRenderer") {
                    if w.pointer("/primaryRenderer/playlistPanelVideoRenderer/videoId").and_then(Value::as_str) == Some(vid) {
                        return Some(w);
                    }
                }
                map.values().find_map(|x| find_wrapper(x, vid))
            }
            Value::Array(items) => items.iter().find_map(|x| find_wrapper(x, vid)),
            _ => None,
        }
    }
    fn find_item<'a>(v: &'a Value, vid: &str) -> Option<&'a Value> {
        match v {
            Value::Object(map) => {
                if let Some(r) = map.get("playlistPanelVideoRenderer") {
                    if r.get("videoId").and_then(Value::as_str) == Some(vid) {
                        return Some(r);
                    }
                }
                map.values().find_map(|x| find_item(x, vid))
            }
            Value::Array(items) => items.iter().find_map(|x| find_item(x, vid)),
            _ => None,
        }
    }
    let own = find_item(root, video_id)?;
    if is_real_video(music_video_type(own)) {
        return Some(VideoSource { video_id: video_id.to_string(), segments: Vec::new() });
    }
    let wrapper = find_wrapper(root, video_id)?;
    wrapper.get("counterpart")?.as_array()?.iter().find_map(|c| {
        let r = c.pointer("/counterpartRenderer/playlistPanelVideoRenderer")?;
        if !is_real_video(music_video_type(r)) {
            return None;
        }
        let num = |v: &Value, k: &str| {
            v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
        };
        let segments = c
            .pointer("/segmentMap/segment")
            .and_then(Value::as_array)
            .map(|segs| {
                segs.iter()
                    .filter_map(|s| {
                        Some(VideoSegment {
                            audio_ms: num(s, "primaryVideoStartTimeMilliseconds")?,
                            video_ms: num(s, "counterpartVideoStartTimeMilliseconds")?,
                            dur_ms: num(s, "durationMilliseconds")?,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(VideoSource { video_id: r.get("videoId")?.as_str()?.to_string(), segments })
    })
}

#[cfg(test)]
mod lyrics_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_timed_lyrics_with_string_or_number_times() {
        let root = json!({"contents": {"elementRenderer": {"newElement": {"type": {"componentType": {"model": {
            "timedLyricsModel": {"lyricsData": {"timedLyricsData": [
                {"lyricLine": "first", "cueRange": {"startTimeMilliseconds": "1200"}},
                {"lyricLine": "second", "cueRange": {"startTimeMilliseconds": 3400}}
            ]}}}}}}}}});
        let l = parse_lyrics_response(&root).expect("timed");
        assert_eq!(l.lines, vec!["first", "second"]);
        assert_eq!(l.times_ms, Some(vec![1200, 3400]));
    }

    #[test]
    fn finds_linked_music_video_with_timings() {
        let ty = |t: &str| json!({"watchEndpoint": {"watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": t}}}});
        let root = json!({"x": [{"playlistPanelVideoWrapperRenderer": {
            "primaryRenderer": {"playlistPanelVideoRenderer": {"videoId": "song", "navigationEndpoint": ty("MUSIC_VIDEO_TYPE_ATV")}},
            "counterpart": [{"counterpartRenderer": {"playlistPanelVideoRenderer": {"videoId": "vid", "navigationEndpoint": ty("MUSIC_VIDEO_TYPE_OMV")}},
                "segmentMap": {"segment": [{"primaryVideoStartTimeMilliseconds": "193", "counterpartVideoStartTimeMilliseconds": "0", "durationMilliseconds": "1000"}]}}]
        }}]});
        let v = parse_watch_video(&root, "song").expect("video");
        assert_eq!(v.video_id, "vid");
        assert_eq!(v.segments, vec![VideoSegment { audio_ms: 193, video_ms: 0, dur_ms: 1000 }]);
        let plain = json!({"x": {"playlistPanelVideoRenderer": {"videoId": "s", "navigationEndpoint": ty("MUSIC_VIDEO_TYPE_ATV")}}});
        assert_eq!(parse_watch_video(&plain, "s"), None);
    }
}
