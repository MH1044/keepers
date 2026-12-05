//! The `keepers` URI scheme, the only way images reach the window: `thumb/<shoot>/<frame>`,
//! `preview/<shoot>/<frame>` and `face/<shoot>/<frame>/<n>`. Ids are checked by the core before
//! anything is read, so a request never names a path; anything unknown is a 404 with no body.

use keepers_core::view::{ImageError, ImageRequest};
use tauri::{Manager, Runtime};

use crate::state::AppState;

/// One answer of the scheme handler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl ProtocolResponse {
    /// The value of a header; `name` is compared without regard to case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn empty(status: u16) -> ProtocolResponse {
        ProtocolResponse {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// The response as Tauri sends it.
    pub fn into_http(self) -> tauri::http::Response<Vec<u8>> {
        let mut builder = tauri::http::Response::builder().status(self.status);
        for (name, value) in &self.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        builder
            .body(self.body)
            .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
    }
}

/// Answers one request. `path` is the request path, with or without its leading `/`. A 200
/// carries `content-type: image/jpeg` and `cache-control: max-age=3600` (and, for a preview,
/// `x-keepers-orientation`); an unknown or malformed id is a 404; a frame whose files cannot be
/// read is a 500. Both have an empty body.
pub fn respond(state: &AppState, path: &str) -> ProtocolResponse {
    let Some(request) = ImageRequest::parse(path) else {
        return ProtocolResponse::empty(404);
    };
    let Some(images) = state.frame_images(&request.shoot_id, &request.frame_id) else {
        return ProtocolResponse::empty(404);
    };
    match images.serve(&request.kind) {
        Ok(image) => {
            let mut headers = vec![
                ("content-type".to_string(), "image/jpeg".to_string()),
                ("cache-control".to_string(), "max-age=3600".to_string()),
                // The window may read the orientation with `fetch` from its own origin.
                ("access-control-allow-origin".to_string(), "*".to_string()),
            ];
            if let Some(orientation) = image.orientation {
                headers.push(("x-keepers-orientation".to_string(), orientation.to_string()));
                headers.push((
                    "access-control-expose-headers".to_string(),
                    "x-keepers-orientation".to_string(),
                ));
            }
            ProtocolResponse {
                status: 200,
                headers,
                body: image.jpeg,
            }
        }
        Err(ImageError::NotFound) => ProtocolResponse::empty(404),
        Err(ImageError::Unreadable(_)) => ProtocolResponse::empty(500),
    }
}

/// Registers the `keepers` scheme. Requests are answered on the blocking pool, so a large
/// preview read from a slow card never holds up the window.
pub fn register<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.register_asynchronous_uri_scheme_protocol("keepers", |ctx, request, responder| {
        let app = ctx.app_handle().clone();
        let path = request.uri().path().to_string();
        tauri::async_runtime::spawn_blocking(move || {
            let response = match app.try_state::<AppState>() {
                Some(state) => respond(&state, &path),
                None => ProtocolResponse::empty(404),
            };
            responder.respond(response.into_http());
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppConfig, RecordingSink};
    use std::sync::Arc;

    #[test]
    fn headers_are_found_whatever_their_case() {
        let r = ProtocolResponse {
            status: 200,
            headers: vec![("Content-Type".into(), "image/jpeg".into())],
            body: Vec::new(),
        };
        assert_eq!(r.header("content-type"), Some("image/jpeg"));
        assert_eq!(r.header("CONTENT-TYPE"), Some("image/jpeg"));
        assert_eq!(r.header("x-keepers-orientation"), None);
        let http = r.into_http();
        assert_eq!(http.status(), 200);
        assert_eq!(http.headers()["content-type"], "image/jpeg");
    }

    #[test]
    fn the_images_of_an_open_shoot_are_served() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen/basic");
        assert!(
            fixture.is_dir(),
            "generate the fixtures first: cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1"
        );
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::for_data_root(dir.path());
        config.analyse_on_open = false;
        let state = AppState::new(config, Arc::new(RecordingSink::default()));
        let opened = crate::commands::shoot_open(&state, fixture.to_str().unwrap()).unwrap();
        assert_eq!(opened.job_id, None);
        let page = crate::commands::frames_page(
            &state,
            &opened.shoot_id,
            0,
            10,
            &crate::commands::Filter::default(),
            false,
            &[],
        )
        .unwrap();
        let shoot = &opened.shoot_id;
        let frame = &page.rows[0].frame_id;

        let thumb = respond(&state, &format!("/thumb/{shoot}/{frame}"));
        assert_eq!(thumb.status, 200);
        assert_eq!(thumb.header("Content-Type"), Some("image/jpeg"));
        assert_eq!(thumb.header("cache-control"), Some("max-age=3600"));
        let cached = keepers_core::paths::DataDir::under(dir.path()).thumb_path(
            &keepers_core::ingest::ShootId(shoot.clone()),
            &keepers_core::ingest::FrameId(frame.clone()),
        );
        assert_eq!(thumb.body, std::fs::read(cached).unwrap());
        assert_eq!(thumb.header("x-keepers-orientation"), None);

        let preview = respond(&state, &format!("preview/{shoot}/{frame}"));
        assert_eq!(preview.status, 200);
        assert_eq!(preview.header("x-keepers-orientation"), Some("1"));
        assert_eq!(&preview.body[..2], [0xFF, 0xD8]);

        // Faces were not checked; another frame id is not in the shoot.
        assert_eq!(
            respond(&state, &format!("face/{shoot}/{frame}/0")).status,
            404
        );
        let other = "f".repeat(32);
        assert_eq!(
            respond(&state, &format!("thumb/{shoot}/{other}")).status,
            404
        );
        assert_eq!(
            respond(&state, &format!("thumb/{other}/{frame}")).status,
            404
        );
    }

    #[test]
    fn a_thumbnail_that_cannot_be_read_is_500_with_no_body() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen/basic");
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::for_data_root(dir.path());
        config.analyse_on_open = false;
        let state = AppState::new(config, Arc::new(RecordingSink::default()));
        let opened = crate::commands::shoot_open(&state, fixture.to_str().unwrap()).unwrap();
        let page = crate::commands::frames_page(
            &state,
            &opened.shoot_id,
            0,
            10,
            &crate::commands::Filter::default(),
            false,
            &[],
        )
        .unwrap();
        let (shoot, frame) = (&opened.shoot_id, &page.rows[0].frame_id);
        let cached = keepers_core::paths::DataDir::under(dir.path()).thumb_path(
            &keepers_core::ingest::ShootId(shoot.clone()),
            &keepers_core::ingest::FrameId(frame.clone()),
        );
        // A folder where the thumbnail should be: the frame is known, its file unreadable.
        std::fs::remove_file(&cached).unwrap();
        std::fs::create_dir_all(&cached).unwrap();
        let r = respond(&state, &format!("thumb/{shoot}/{frame}"));
        assert_eq!((r.status, r.body.len()), (500, 0));
        assert!(r.headers.is_empty());
    }

    #[test]
    fn malformed_and_unknown_ids_are_404_with_no_body() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(
            AppConfig::for_data_root(dir.path()),
            Arc::new(RecordingSink::default()),
        );
        let s = "0123456789abcdef0123456789abcdef";
        for path in [
            String::new(),
            format!("/thumb/{s}/{s}"),
            format!("thumb/{s}/{s}"),
            format!("preview/{s}/{s}"),
            format!("face/{s}/{s}/0"),
            format!("thumb/{s}/../../settings.json"),
            "thumb/x/y".to_string(),
            format!("other/{s}/{s}"),
        ] {
            let r = respond(&state, &path);
            assert_eq!((r.status, r.body.len()), (404, 0), "{path}");
        }
    }
}
