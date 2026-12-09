//! Item images: posters, album covers, photos.

use super::Client;
use anyhow::{Result, bail};
use reqwest::header;

/// Bounding box for the image the server sends, in pixels. The server scales it down;
/// the terminal only needs a fraction of a full-size photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MaxSize {
    pub width: u32,
    pub height: u32,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

impl Client {
    /// The primary image of an item (JPEG/PNG/WebP bytes), scaled to fit `max`.
    pub async fn primary_image(&self, item_id: &str, max: MaxSize) -> Result<Vec<u8>> {
        if !valid_id(item_id) {
            bail!("invalid item id");
        }
        let path = format!("Items/{item_id}/Images/Primary");
        let (w, h) = (max.width.to_string(), max.height.to_string());
        let builder = self
            .http
            .get(self.base.join(&path)?)
            .header(header::AUTHORIZATION, self.auth_header())
            .header(header::ACCEPT, "image/jpeg, image/png, image/webp")
            .query(&[
                ("maxWidth", w.as_str()),
                ("maxHeight", h.as_str()),
                ("quality", "90"),
            ]);
        let response = self.send(builder, &path).await?;
        Ok(response.bytes().await?.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_server::{Route, TestServer};

    #[tokio::test]
    async fn fetches_a_scaled_primary_image() {
        let server = TestServer::start(vec![Route::json(
            "GET",
            "/Items/abc123/Images/Primary",
            "IMAGEBYTES",
        )])
        .await;
        let client = Client::new(&server.url(), "dev").unwrap().with_token("tok");
        let bytes = client
            .primary_image(
                "abc123",
                MaxSize {
                    width: 400,
                    height: 600,
                },
            )
            .await
            .unwrap();
        assert_eq!(bytes, b"IMAGEBYTES");
        let req = server.single_request();
        assert_eq!(req.query_param("maxWidth"), Some("400"));
        assert_eq!(req.query_param("maxHeight"), Some("600"));
        assert!(
            req.header("authorization")
                .unwrap()
                .contains(r#"Token="tok""#)
        );
        assert!(req.header("accept").unwrap().starts_with("image/"));
    }

    #[tokio::test]
    async fn rejects_bad_ids_without_a_request() {
        let client = Client::new("http://127.0.0.1:9", "dev").unwrap();
        let max = MaxSize {
            width: 1,
            height: 1,
        };
        assert!(client.primary_image("../System", max).await.is_err());
    }
}
