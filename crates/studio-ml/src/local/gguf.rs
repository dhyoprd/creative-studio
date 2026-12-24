//! A GGUF file as a network's weights, read one tensor at a time, as
//! `tensors.rs` reads safetensors. A tensor that is quantized stays so.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Mutex};

use candle_core::quantized::gguf_file::{Content, TensorInfo};
use candle_core::quantized::{GgmlDType, QTensor};
use candle_core::{DType, Device, Error, Result, Shape, Tensor};
use candle_nn::var_builder::SimpleBackend;
use candle_nn::{Init, VarBuilder};
use studio_core::CancelSignal;

/// The tensors of a file, or those whose names begin with a prefix, on their
/// way to a device. It is asked as candle's own `quantized_var_builder` is,
/// which reads all of a file before anything can stop it.
#[derive(Clone)]
pub(super) struct Gguf {
    opened: Arc<Opened>,
    prefix: String,
    device: Device,
}

struct Opened {
    file: Mutex<BufReader<File>>,
    content: Content,
    /// Loading many gigabytes takes a while, and stops with an error once
    /// this is set.
    cancel: CancelSignal,
}

impl Gguf {
    /// The file at `path`, which the weight store checked, for `device`.
    pub fn open(path: &Path, device: &Device, cancel: CancelSignal) -> Result<Gguf> {
        let mut file = BufReader::new(File::open(path)?);
        let content = Content::read(&mut file)?;
        Ok(Gguf {
            opened: Arc::new(Opened {
                file: Mutex::new(file),
                content,
                cancel,
            }),
            prefix: String::new(),
            device: device.clone(),
        })
    }

    /// The bytes that all of them take on the device, those that a network
    /// leaves out included.
    pub fn bytes(&self) -> u64 {
        let tensors = self.opened.content.tensor_infos.values();
        let bytes = tensors.map(|tensor| {
            let numbers = tensor.shape.elem_count();
            match tensor.ggml_dtype {
                // What isn't quantized is computed with in 32 bits.
                GgmlDType::F32 | GgmlDType::F16 | GgmlDType::BF16 => 4 * numbers,
                kind => numbers / kind.block_size() * kind.type_size(),
            }
        });
        bytes.sum::<usize>() as u64
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Those whose names go on with `name` and a dot.
    pub fn pp(&self, name: impl std::fmt::Display) -> Gguf {
        Gguf {
            prefix: format!("{}{name}.", self.prefix),
            ..self.clone()
        }
    }

    fn full(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }

    /// The tensor `name`, which has to be of `shape`.
    pub fn get(&self, shape: impl Into<Shape>, name: &str) -> Result<Arc<QTensor>> {
        let name = self.full(name);
        let shape = shape.into();
        let found = &self.opened.info(&name)?.shape;
        if *found != shape {
            return Err(Error::msg(format!(
                "{name} is {found:?} in the weights, not {shape:?}"
            )));
        }
        self.opened.read(&name, &self.device).map(Arc::new)
    }

    /// All of them as plain numbers, for layers that take no others.
    pub fn plain(&self) -> VarBuilder<'static> {
        VarBuilder::from_backend(Box::new(self.clone()), DType::F32, self.device.clone())
    }
}

impl Opened {
    fn info(&self, name: &str) -> Result<&TensorInfo> {
        let info = self.content.tensor_infos.get(name);
        info.ok_or_else(|| Error::msg(format!("the weights lack {name}")))
    }

    fn read(&self, name: &str, device: &Device) -> Result<QTensor> {
        if self.cancel.is_cancelled() {
            return Err(Error::msg("nobody wants it any more"));
        }
        let info = self.info(name)?;
        // A read that panics leaves nothing a later one relies on.
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        info.read(&mut *file, self.content.tensor_data_offset, device)
    }
}

impl SimpleBackend for Gguf {
    fn get(
        &self,
        shape: Shape,
        name: &str,
        _: Init,
        dtype: DType,
        device: &Device,
    ) -> Result<Tensor> {
        Gguf::get(self, shape, name)?
            .dequantize(device)?
            .to_dtype(dtype)
    }

    fn get_unchecked(&self, name: &str, dtype: DType, device: &Device) -> Result<Tensor> {
        let tensor = self.opened.read(&self.full(name), device)?;
        tensor.dequantize(device)?.to_dtype(dtype)
    }

    fn contains_tensor(&self, name: &str) -> bool {
        self.opened.info(&self.full(name)).is_ok()
    }
}
