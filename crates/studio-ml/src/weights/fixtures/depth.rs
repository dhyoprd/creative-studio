//! Depth Anything V2 in the layout of its publisher's safetensors file, name
//! by name, with noise for numbers and as few of them as it can do with.

use super::Noise;
use crate::local::Shape;

/// Four blocks of two heads: small, so that a test build, which isn't
/// optimised, runs it in a moment. It was "trained" on pictures of 4 × 4
/// patches, which are 56 pixels a side.
pub(crate) const SHAPE: Shape = Shape {
    features: 12,
    heads: 2,
    blocks: 4,
    taps: [1, 2, 3, 4],
    taps_to: [4, 6, 8, 10],
    fused: 8,
    last: 4,
    grid: 4,
};

/// The file of a network of `shape`, always the same.
pub(super) fn file(shape: &Shape) -> Vec<u8> {
    let (mut entries, mut numbers) = (Vec::new(), Vec::new());
    let mut noise = Noise(125);
    for (name, sizes) in tensors(shape) {
        let from = numbers.len() * size_of::<f32>();
        let count: usize = sizes.iter().product();
        numbers.extend((0..count).map(|_| number(&name, &sizes, &mut noise)));
        let to = numbers.len() * size_of::<f32>();
        entries.push(format!(
            r#""{name}":{{"dtype":"F32","shape":{sizes:?},"data_offsets":[{from},{to}]}}"#
        ));
    }
    let mut header = format!("{{{}}}", entries.join(","));
    // The numbers begin at a multiple of 8, as the format wants them to.
    while !header.len().is_multiple_of(8) {
        header.push(' ');
    }
    let mut file = (header.len() as u64).to_le_bytes().to_vec();
    file.extend_from_slice(header.as_bytes());
    file.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
    file
}

/// One number of the tensor `name`: noise, of a size that neither dies away
/// nor grows from layer to layer.
fn number(name: &str, sizes: &[usize], noise: &mut Noise) -> f32 {
    let noise = noise.number();
    if name == "head.conv3.bias" {
        // Anything below 0 is cut off after it, and all of it could be.
        4.0
    } else if name.ends_with("bias") {
        noise / 4.0
    } else if sizes.len() == 1 {
        // What a layer norm or a layer scale multiplies by.
        1.0 + noise / 2.0
    } else if name.starts_with("backbone.embeddings") {
        noise
    } else {
        let inputs: usize = sizes[1..].iter().product();
        noise * (3.0 / inputs as f32).sqrt()
    }
}

/// Every tensor of the publisher's file, in no matter what order, with its
/// sizes in a network of `shape`.
fn tensors(shape: &Shape) -> Vec<(String, Vec<usize>)> {
    let (size, fused, last) = (shape.features, shape.fused, shape.last);
    let mut all = Vec::new();
    let mut add = |name: String, sizes: &[usize]| all.push((name, sizes.to_vec()));
    let mut layer = |name: String, sizes: &[usize]| {
        add(format!("{name}.weight"), sizes);
        add(format!("{name}.bias"), &sizes[..1]);
    };

    let of = |name: &str| format!("backbone.{name}");
    let patch = [size, 3, 14, 14];
    layer(of("embeddings.patch_embeddings.projection"), &patch);
    for block in 0..shape.blocks {
        let of = |name: &str| format!("backbone.encoder.layer.{block}.{name}");
        for name in ["query", "key", "value"] {
            layer(of(&format!("attention.attention.{name}")), &[size, size]);
        }
        layer(of("attention.output.dense"), &[size, size]);
        layer(of("mlp.fc1"), &[4 * size, size]);
        layer(of("mlp.fc2"), &[size, 4 * size]);
        layer(of("norm1"), &[size]);
        layer(of("norm2"), &[size]);
    }
    layer(of("layernorm"), &[size]);

    for (level, &channels) in shape.taps_to.iter().enumerate() {
        let of = |name: &str| format!("neck.reassemble_stage.layers.{level}.{name}");
        layer(of("projection"), &[channels, size, 1, 1]);
        // How large a pixel's part of the picture is at each level.
        if let Some(side) = [Some(4), Some(2), None, Some(3)][level] {
            layer(of("resize"), &[channels, channels, side, side]);
        }
        let of = |name: &str| format!("neck.fusion_stage.layers.{level}.{name}");
        layer(of("projection"), &[fused, fused, 1, 1]);
        for name in ["residual_layer1", "residual_layer2"] {
            for conv in ["convolution1", "convolution2"] {
                layer(of(&format!("{name}.{conv}")), &[fused, fused, 3, 3]);
            }
        }
    }
    layer("head.conv1".to_owned(), &[fused / 2, fused, 3, 3]);
    layer("head.conv2".to_owned(), &[last, fused / 2, 3, 3]);
    layer("head.conv3".to_owned(), &[1, last, 1, 1]);

    let positions = 1 + shape.grid * shape.grid;
    add(of("embeddings.cls_token"), &[1, 1, size]);
    add(of("embeddings.mask_token"), &[1, size]);
    add(of("embeddings.position_embeddings"), &[1, positions, size]);
    for block in 0..shape.blocks {
        for scale in ["layer_scale1", "layer_scale2"] {
            add(
                format!("backbone.encoder.layer.{block}.{scale}.lambda1"),
                &[size],
            );
        }
    }
    for (level, &channels) in shape.taps_to.iter().enumerate() {
        add(
            format!("neck.convs.{level}.weight"),
            &[fused, channels, 3, 3],
        );
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The counts are those of the header of `model.safetensors`, whose
    /// SHA-256 the catalog pins.
    #[test]
    fn it_is_laid_out_as_the_publishers_file_is() {
        let small = tensors(&Shape::SMALL);
        let numbers: usize = small.iter().map(|(_, s)| s.iter().product::<usize>()).sum();

        assert_eq!((small.len(), numbers), (287, 24_785_089));
    }
}
