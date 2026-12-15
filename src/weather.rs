//! Open-Meteo place search and current-weather fetch helpers.

use std::io::Read;
use std::time::Duration;

use crate::settings::WeatherLocation;

#[derive(Debug, PartialEq)]
pub struct Place {
    pub name: String,
    pub location: WeatherLocation,
}

pub fn search_places(query: &str) -> Option<Vec<Place>> {
    let response = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(12))
        .build()
        .get("https://geocoding-api.open-meteo.com/v1/search")
        .query("name", query)
        .query("count", "8")
        .query("language", "en")
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    response.into_reader().take(256 * 1024).read_to_end(&mut bytes).ok()?;
    parse_places(&serde_json::from_slice::<serde_json::Value>(&bytes).ok()?)
}

pub fn parse_places(json: &serde_json::Value) -> Option<Vec<Place>> {
    if json.get("error").and_then(serde_json::Value::as_bool).unwrap_or(false) {
        return None;
    }
    let Some(results) = json.get("results") else { return Some(Vec::new()) };
    Some(
        results
            .as_array()?
            .iter()
            .take(8)
            .filter_map(|place| {
                let location =
                    WeatherLocation::new(place.get("latitude")?.as_f64()?, place.get("longitude")?.as_f64()?)?;
                let mut parts: Vec<&str> = Vec::new();
                for field in ["name", "admin1", "country"] {
                    let text = place.get(field).and_then(serde_json::Value::as_str).unwrap_or("").trim();
                    if !text.is_empty()
                        && !parts.contains(&text)
                        && text.len() < 160
                        && !text.chars().any(char::is_control)
                    {
                        parts.push(text);
                    }
                }
                if parts.is_empty() {
                    return None;
                }
                Some(Place { name: parts.join(", "), location })
            })
            .collect(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub celsius: f64,
    pub description: &'static str,
}

pub fn fetch_weather(location: WeatherLocation) -> Option<Reading> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,weather_code",
        location.latitude, location.longitude
    );
    let response = ureq::AgentBuilder::new().timeout(Duration::from_secs(12)).build().get(&url).call().ok()?;
    let mut bytes = Vec::new();
    response.into_reader().take(256 * 1024).read_to_end(&mut bytes).ok()?;
    parse_weather(&serde_json::from_slice::<serde_json::Value>(&bytes).ok()?)
}

pub fn parse_weather(json: &serde_json::Value) -> Option<Reading> {
    let current = json.get("current")?;
    let celsius = current.get("temperature_2m")?.as_f64()?;
    if !celsius.is_finite() || !(-100.0..=65.0).contains(&celsius) {
        return None;
    }
    let description = match current.get("weather_code")?.as_u64()? {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51 | 53 | 55 | 56 | 57 => "Drizzle",
        61 | 63 | 65 | 66 | 67 => "Rain",
        71 | 73 | 75 | 77 => "Snow",
        80..=82 => "Rain showers",
        85 | 86 => "Snow showers",
        95 | 96 | 99 => "Thunderstorm",
        _ => return None,
    };
    Some(Reading { celsius, description })
}

pub fn format_reading(reading: Reading, fahrenheit: bool) -> String {
    let (raw, unit) = if fahrenheit { (reading.celsius * 9.0 / 5.0 + 32.0, 'F') } else { (reading.celsius, 'C') };
    let rounded = raw.round();
    let display = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{display:.0}\u{00b0}{unit} \u{00b7} {}", reading.description)
}

pub fn weather_text(json: &serde_json::Value, fahrenheit: bool) -> Option<String> {
    parse_weather(json).map(|reading| format_reading(reading, fahrenheit))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn place_search_labels_distinguish_regions_and_ignore_bad_coordinates() {
        let places = parse_places(&json!({"results":[
            {"name":"Springfield","admin1":"Illinois","country":"United States","latitude":39.78,"longitude":-89.65},
            {"name":"Invalid","latitude":999,"longitude":0}
        ]}))
        .unwrap();
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].name, "Springfield, Illinois, United States");
        assert_eq!(parse_places(&json!({})), Some(vec![]));
        assert_eq!(parse_places(&json!({"error":true})), None);
    }

    #[test]
    fn formats_current_weather_in_celsius_and_fahrenheit_and_rejects_invalid() {
        let sample = json!({"current":{"temperature_2m":24.2,"weather_code":0}});
        assert_eq!(weather_text(&sample, false), Some("24\u{00b0}C \u{00b7} Clear".into()));
        assert_eq!(weather_text(&sample, true), Some("76\u{00b0}F \u{00b7} Clear".into()));

        let freezing = json!({"current":{"temperature_2m":0.0,"weather_code":71}});
        assert_eq!(weather_text(&freezing, false), Some("0\u{00b0}C \u{00b7} Snow".into()));
        assert_eq!(weather_text(&freezing, true), Some("32\u{00b0}F \u{00b7} Snow".into()));

        let near_zero = json!({"current":{"temperature_2m":-0.2,"weather_code":3}});
        assert_eq!(weather_text(&near_zero, false), Some("0\u{00b0}C \u{00b7} Overcast".into()));

        assert_eq!(weather_text(&json!({"current":{}}), false), None);
        assert_eq!(weather_text(&json!({"current":{"temperature_2m":999,"weather_code":0}}), false), None);
        assert_eq!(weather_text(&json!({"current":{"temperature_2m":24,"weather_code":999}}), false), None);
    }
}
