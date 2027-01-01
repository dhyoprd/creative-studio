//! What lights the meshes of a Set, and is seen behind them.

use studio_core::{
    EnvironmentKind, Light, LightKind, Millionths, ResolvedEnvironment, ResolvedSet,
};

use crate::compositor::{CANVAS, extent};
use crate::renderer::{Gpu, UNIFORM};
use crate::sky::{PANORAMA, SAMPLER, Sky, all_around};
use crate::view::View;

/// The least that the cosines of a cone's two angles are apart, as glTF has it.
const SHARPEST: f64 = 0.001;

/// Lights and surroundings, for every pipeline that needs them.
pub(crate) struct Lighting {
    layout: wgpu::BindGroupLayout,
    behind: wgpu::RenderPipeline,
    all_around: wgpu::Sampler,
    /// A panorama that is white all over.
    white: Sky,
}

/// What lights one picture.
pub(crate) struct Lit {
    bindings: wgpu::BindGroup,
    /// Whether the surroundings are seen, and not only what they light.
    is_seen: bool,
}

/// What is all around, as far as it is known.
struct Around<'a> {
    sky: &'a Sky,
    brightness: [f64; 3],
    /// As a share of all the way around.
    turn: f64,
    is_seen: bool,
}

impl Lighting {
    pub(crate) fn new(gpu: &Gpu, samples: u32, depth: wgpu::TextureFormat) -> Lighting {
        let device = &gpu.device;
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        };
        let lights = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("light"),
            entries: &[
                entry(0, UNIFORM),
                wgpu::BindGroupLayoutEntry {
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ..entry(1, lights)
                },
                entry(2, PANORAMA),
                entry(3, PANORAMA),
                entry(4, PANORAMA),
                entry(5, SAMPLER),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("light"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("surroundings"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let behind = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("surroundings"),
            layout: Some(&pipeline),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("behind"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("paint_behind"),
                compilation_options: Default::default(),
                targets: &[Some(CANVAS.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Lighting {
            white: white(gpu),
            all_around: all_around(device),
            layout,
            behind,
        }
    }

    /// How all of it is bound.
    pub(crate) fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }

    /// Gets what lights `set` ready for a picture of it that is `height` pixels high
    /// and taken from `view`. `sky` is the picture of its environment, once that
    /// is there. Until then it is as if it had none.
    pub(crate) fn prepare(
        &self,
        gpu: &Gpu,
        set: &ResolvedSet,
        sky: Option<&Sky>,
        view: &View,
        height: u32,
    ) -> Lit {
        let around = self.around(set, sky);
        let [ahead, right, up] = view.towards();
        // How much of the surroundings a pixel has, beside one of theirs.
        let pixel = 2.0 * length(up) / f64::from(height);
        let smaller = pixel * f64::from(around.sky.height) / std::f64::consts::PI;
        let surroundings = [
            (around.brightness, around.turn),
            (ahead, set.lights.len() as f64),
            (right, smaller.log2().max(0.0)),
            (up, f64::from(Sky::ROUGHEST)),
        ];
        let usage = wgpu::BufferUsages::UNIFORM;
        let surroundings = gpu.buffer("surroundings", packed(&surroundings), usage);
        let mut lights: Vec<_> = set.lights.iter().flat_map(|it| shining(it, view)).collect();
        if lights.is_empty() {
            // A buffer can't be empty.
            lights = vec![([0.0; 3], 0.0); 3];
        }
        let lights = gpu.buffer("lights", packed(&lights), wgpu::BufferUsages::STORAGE);
        let Sky {
            seen,
            mirrored,
            fallen,
            ..
        } = around.sky;
        let entries = [
            surroundings.as_entire_binding(),
            lights.as_entire_binding(),
            wgpu::BindingResource::TextureView(seen),
            wgpu::BindingResource::TextureView(mirrored),
            wgpu::BindingResource::TextureView(fallen),
            wgpu::BindingResource::Sampler(&self.all_around),
        ];
        let entries: Vec<_> = (0..)
            .zip(entries)
            .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
            .collect();
        Lit {
            bindings: gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("light"),
                layout: &self.layout,
                entries: &entries,
            }),
            is_seen: around.is_seen,
        }
    }

    fn around<'a>(&'a self, set: &ResolvedSet, sky: Option<&'a Sky>) -> Around<'a> {
        let plain = |brightness, is_seen| Around {
            sky: &self.white,
            brightness,
            turn: 0.0,
            is_seen,
        };
        let Some(ResolvedEnvironment { environment, .. }) = &set.environment else {
            // Where nothing shines at all, as much light comes from everywhere.
            let even = if set.is_lit() { 0.0 } else { 1.0 };
            return plain([even; 3], false);
        };
        let brightness = environment.brightness.value();
        match (environment.kind, sky) {
            (EnvironmentKind::Color(color), _) => {
                plain(color.0.map(|part| part.value() * brightness), true)
            }
            (EnvironmentKind::Picture { turn, .. }, Some(sky)) => Around {
                sky,
                brightness: [brightness * f64::from(sky.scale); 3],
                turn: turn.value() / 360.0,
                is_seen: true,
            },
            (EnvironmentKind::Picture { .. }, None) => {
                let even = if set.lights.is_empty() { 1.0 } else { 0.0 };
                plain([even; 3], false)
            }
        }
    }

    /// Draws what is all around, behind all that was drawn so far.
    pub(crate) fn draw_behind(&self, pass: &mut wgpu::RenderPass<'_>, lit: &Lit) {
        if lit.is_seen {
            pass.set_pipeline(&self.behind);
            lit.bind(pass);
            pass.draw(0..3, 0..1);
        }
    }
}

impl Lit {
    /// Has what is drawn next lit.
    pub(crate) fn bind(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_bind_group(0, &self.bindings, &[]);
    }
}

/// What every shader that lights something begins with.
pub(crate) const SHADER: &str =
    concat!(include_str!("all_around.wgsl"), include_str!("light.wgsl"));

/// `light` as the shader's `Light`.
fn shining(light: &Light, view: &View) -> [([f64; 3], f64); 3] {
    let settings = &light.settings;
    let brightness = settings.brightness.value();
    let color = settings.color.0.map(|part| part.value() * brightness);
    let of = |numbers: [Millionths; 3]| numbers.map(Millionths::value);
    let from_eye = |position| {
        let position = of(position);
        [0, 1, 2].map(|i| position[i] - view.at[i])
    };
    // What doesn't fade is at its full brightness at any angle.
    let (position, direction, [fades, fades_from]) = match settings.kind {
        LightKind::Point { position } => (Some(from_eye(position)), [0.0; 3], [0.0, 1.0]),
        LightKind::Spot {
            position,
            direction,
            inner,
            outer,
        } => {
            let [inner, outer] = [inner, outer].map(|angle| angle.value().to_radians().cos());
            let fades = 1.0 / (inner - outer).max(SHARPEST);
            (
                Some(from_eye(position)),
                of(direction),
                [fades, -outer * fades],
            )
        }
        LightKind::Directional { direction } => (None, of(direction), [0.0, 1.0]),
    };
    let is_somewhere = if position.is_some() { 1.0 } else { 0.0 };
    [
        (position.unwrap_or_default(), is_somewhere),
        (direction, fades),
        (color, fades_from),
    ]
}

/// Three numbers and one, as a shader's `vec3` and the number after it are kept.
fn packed(rows: &[([f64; 3], f64)]) -> impl Iterator<Item = f32> {
    let rows = rows.iter();
    rows.flat_map(|([x, y, z], w)| [x, y, z, w].map(|&number| number as f32))
}

fn length(vector: [f64; 3]) -> f64 {
    crate::view::dot(vector, vector).sqrt()
}

fn white(gpu: &Gpu) -> Sky {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("white"),
        size: extent(1, 1),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let layout = wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(4),
        rows_per_image: None,
    };
    gpu.queue
        .write_texture(texture.as_image_copy(), &[255; 4], layout, extent(1, 1));
    let view = texture.create_view(&Default::default());
    Sky {
        seen: view.clone(),
        mirrored: view.clone(),
        fallen: view,
        scale: 1.0,
        height: 1,
    }
}
