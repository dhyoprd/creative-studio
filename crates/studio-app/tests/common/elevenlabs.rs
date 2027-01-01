//! ElevenLabs' adapter against a server on this machine that stands in for
//! ElevenLabs.

use std::sync::Arc;

use studio_core::{
    EndpointDescriptor, JobRequest, KeyReader, Provider, ProviderId, ProviderKey, Rational,
    SecretError,
};
use studio_ml::ProvidersConfig;
use studio_ml::local::Devices;

use super::jobs::no_weights;
use super::secrecy::KEY;

/// Its Endpoint.
pub const ENDPOINT: &str = "elevenlabs/text-to-sound-v3";
/// Its Endpoint for music.
pub const MUSIC_ENDPOINT: &str = "elevenlabs/music-v2.5";
/// The prompt of `elevenlabs/sound_made`.
pub const PROMPT: &str = "A foghorn over calm water";

/// A user whose only Provider Key is this one of ElevenLabs', if there is one.
struct OneKey(Option<&'static str>);

impl KeyReader for OneKey {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        let key = self.0.filter(|_| provider.0 == studio_ml::ELEVENLABS);
        Ok(key.map(|key| ProviderKey::parse(key).unwrap()))
    }
}

/// A new instance of the adapter, which takes `port` for every host.
pub fn elevenlabs(port: u16) -> Arc<dyn Provider> {
    elevenlabs_with(port, Some(KEY))
}

/// [`elevenlabs`], for a user who has set `key`.
pub fn elevenlabs_with(port: u16, key: Option<&'static str>) -> Arc<dyn Provider> {
    let config = ProvidersConfig {
        loopback_port: Some(port),
        ..ProvidersConfig::default()
    };
    let (keys, devices) = (Arc::new(OneKey(key)), Devices::cpu_only());
    studio_ml::providers(&config, keys, no_weights(&config), devices)
        .into_iter()
        .find(|provider| provider.id().0 == studio_ml::ELEVENLABS)
        .expect("ElevenLabs' adapter")
}

pub fn endpoint(provider: &dyn Provider) -> EndpointDescriptor {
    endpoint_called(provider, ENDPOINT)
}

pub fn endpoint_called(provider: &dyn Provider, id: &str) -> EndpointDescriptor {
    let mut endpoints = provider.endpoints().into_iter();
    endpoints.find(|e| e.id.0 == id).unwrap()
}

/// A request for half a second of sound, as the recordings have them.
pub fn sound(prompt: &str) -> JobRequest {
    sound_of(prompt, Rational::new(1, 2).ok())
}

pub fn sound_of(prompt: &str, duration: Option<Rational>) -> JobRequest {
    JobRequest::TextToSoundEffect {
        prompt: prompt.to_owned(),
        duration,
        seed: 0,
    }
}
