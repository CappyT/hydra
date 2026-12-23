//! The body of an HTTP answer, with a limit. The methods of `reqwest::Response`
//! have none, so a server could fill the memory of the launcher.

use std::io::Read;

use reqwest::blocking::Response;
use serde::de::DeserializeOwned;

/// More than the largest answer that the launcher asks for.
const LIMIT: u64 = 64 << 20;

pub fn bytes(response: Response) -> Result<Vec<u8>, String> {
    bytes_up_to(response, LIMIT)
}

pub fn bytes_up_to(body: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    body.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    match bytes.len() as u64 > limit {
        true => Err("the answer is too large".into()),
        false => Ok(bytes),
    }
}

pub fn text(response: Response) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&bytes(response)?).into_owned())
}

pub fn json<T: DeserializeOwned>(response: Response) -> Result<T, String> {
    serde_json::from_slice(&bytes(response)?).map_err(|error| error.to_string())
}

pub async fn text_async(mut response: reqwest::Response) -> Result<String, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if (bytes.len() + chunk.len()) as u64 > LIMIT {
            return Err("the answer is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_endless_body_is_refused() {
        assert!(super::bytes_up_to(std::io::repeat(0), 1000).is_err());
        assert_eq!(
            super::bytes_up_to(&[7; 1000][..], 1000).unwrap().len(),
            1000
        );
    }
}
