//! Safetensors files as a network's weights, read one tensor at a time.
//!
//! candle maps such files into memory or reads them whole. The first is
//! `unsafe`, as another program can change a mapped file, and the second takes
//! memory twice for what is then copied to a GPU. Here a tensor is read,
//! converted to the numbers the network computes in, and moved to the device
//! before the next.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;

use candle_core::{DType, Device, Error, Result, Shape, Tensor};
use candle_nn::var_builder::SimpleBackend;
use candle_nn::{Init, VarBuilder};
use serde::Deserialize;
use studio_core::CancelSignal;

/// The tensors of some files. The weight store checked that the files are
/// sound.
pub(super) struct TensorFiles {
    files: Vec<Mutex<File>>,
    tensors: HashMap<String, Place>,
    /// Loading many gigabytes takes a while, and stops with an error once
    /// this is set.
    cancel: CancelSignal,
}

struct Place {
    file: usize,
    dtype: DType,
    shape: Vec<usize>,
    from: u64,
    bytes: usize,
}

#[derive(Deserialize)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: (u64, u64),
}

impl TensorFiles {
    pub fn open<'a>(
        paths: impl Iterator<Item = &'a Path>,
        cancel: CancelSignal,
    ) -> Result<TensorFiles> {
        let mut all = TensorFiles {
            files: Vec::new(),
            tensors: HashMap::new(),
            cancel,
        };
        for path in paths {
            all.add(File::open(path)?)?;
        }
        Ok(all)
    }

    fn add(&mut self, mut file: File) -> Result<()> {
        let mut length = [0; 8];
        file.read_exact(&mut length)?;
        let length = u64::from_le_bytes(length);
        let mut header = Vec::new();
        (&mut file).take(length).read_to_end(&mut header)?;
        let header: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(&header).map_err(Error::wrap)?;
        for (name, entry) in header {
            if name == "__metadata__" {
                continue;
            }
            let entry: Entry = serde_json::from_value(entry).map_err(Error::wrap)?;
            let (from, to) = entry.data_offsets;
            let place = Place {
                file: self.files.len(),
                dtype: dtype(&entry.dtype)?,
                shape: entry.shape,
                from: 8 + length + from,
                bytes: to.saturating_sub(from) as usize,
            };
            self.tensors.insert(name, place);
        }
        self.files.push(Mutex::new(file));
        Ok(())
    }

    /// The bytes that all of them take as `dtype`, those that a network
    /// leaves out included.
    pub fn bytes_as(&self, dtype: DType) -> u64 {
        let numbers = self.tensors.values();
        let numbers = numbers.map(|place| place.shape.iter().product::<usize>());
        (numbers.sum::<usize>() * dtype.size_in_bytes()) as u64
    }

    /// The weights as `dtype` on `device`.
    pub fn weights(self, dtype: DType, device: &Device) -> VarBuilder<'static> {
        VarBuilder::from_backend(Box::new(self), dtype, device.clone())
    }

    fn read(&self, name: &str, dtype: DType, device: &Device) -> Result<Tensor> {
        if self.cancel.is_cancelled() {
            return Err(Error::msg("nobody wants it any more"));
        }
        let place = self.tensors.get(name);
        let place = place.ok_or_else(|| Error::msg(format!("the weights lack {name}")))?;
        let mut bytes = vec![0; place.bytes];
        {
            // A read that panics leaves nothing a later one relies on.
            let file = &self.files[place.file];
            let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
            file.seek(SeekFrom::Start(place.from))?;
            file.read_exact(&mut bytes)?;
        }
        Tensor::from_raw_buffer(&bytes, place.dtype, &place.shape, &Device::Cpu)?
            .to_dtype(dtype)?
            .to_device(device)
    }
}

/// The numbers that weights come in here.
fn dtype(name: &str) -> Result<DType> {
    match name {
        "F32" => Ok(DType::F32),
        "F16" => Ok(DType::F16),
        "BF16" => Ok(DType::BF16),
        _ => Err(Error::msg(format!("no network here takes {name} weights"))),
    }
}

impl SimpleBackend for TensorFiles {
    fn get(
        &self,
        shape: Shape,
        name: &str,
        _: Init,
        dtype: DType,
        device: &Device,
    ) -> Result<Tensor> {
        let found = self.tensors.get(name).map(|place| &place.shape[..]);
        if found.is_some_and(|found| found != shape.dims()) {
            let shape = shape.dims();
            return Err(Error::msg(format!(
                "{name} is {found:?} in the weights, not {shape:?}"
            )));
        }
        self.read(name, dtype, device)
    }

    fn get_unchecked(&self, name: &str, dtype: DType, device: &Device) -> Result<Tensor> {
        self.read(name, dtype, device)
    }

    fn contains_tensor(&self, name: &str) -> bool {
        self.tensors.contains_key(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of one tensor, `sizes` large, of little-endian `numbers`.
    fn file(name: &str, dtype: &str, sizes: &[usize], numbers: &[u8]) -> tempfile::NamedTempFile {
        let to = numbers.len();
        let header = format!(
            r#"{{"{name}":{{"dtype":"{dtype}","shape":{sizes:?},"data_offsets":[0,{to}]}}}}"#
        );
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(numbers);
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        file
    }

    #[test]
    fn tensors_of_several_files_are_read_as_what_is_computed_in() {
        let exact = [1.5f32, -2.0].map(f32::to_le_bytes).concat();
        // 1.0 and -3.0 in bf16, which is the upper half of an f32.
        let short = [0x3f80u16, 0xc040].map(u16::to_le_bytes).concat();
        let files = [
            file("a.weight", "F32", &[2], &exact),
            file("b", "BF16", &[2, 1], &short),
        ];
        let open = || {
            let paths = files.iter().map(|file| file.path());
            TensorFiles::open(paths, CancelSignal::default()).unwrap()
        };

        assert_eq!(open().bytes_as(DType::BF16), 8);
        let weights = open().weights(DType::F32, &Device::Cpu);
        let a = weights.pp("a").get(2, "weight").unwrap();
        assert_eq!(a.to_vec1::<f32>().unwrap(), [1.5, -2.0]);
        let b = weights.get((2, 1), "b").unwrap();
        assert_eq!(b.to_vec2::<f32>().unwrap(), [[1.0], [-3.0]]);
        let halved = open().weights(DType::BF16, &Device::Cpu);
        assert_eq!(
            halved.pp("a").get(2, "weight").unwrap().dtype(),
            DType::BF16
        );

        for (shape, name) in [(3, "a.weight"), (2, "c")] {
            let error = weights.get(shape, name).unwrap_err().to_string();
            assert!(error.contains(name), "{error}");
        }
    }

    #[test]
    fn nothing_more_is_read_once_nobody_wants_it() {
        let one = file("a", "F32", &[1], &1f32.to_le_bytes());
        let cancel = CancelSignal::default();
        let files = TensorFiles::open([one.path()].into_iter(), cancel.clone()).unwrap();
        let weights = files.weights(DType::F32, &Device::Cpu);
        assert!(weights.get(1, "a").is_ok());

        cancel.cancel();

        assert!(weights.get(1, "a").is_err());
    }
}
