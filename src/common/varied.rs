//! A material parameter that changes across the map: a birdbrain expression of the world position
//! `x`, `y`, `z` in meters, with angles in degrees, worked out per pixel by `varied.wesl`.
//!
//! A bake is a repeating tile, so it cannot vary along a wall. The material is baked at [`levels`]
//! values of each varying parameter over its declared range, and the shader blends between them.

use std::sync::Arc;

use bevy::prelude::*;
use bevy::render::render_resource::ShaderType;
use birdbrain::{Angles, Builtin, Env, Error, Program, ScalarOp, Type, Value};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Parameters of one material that may vary, each multiplying its bakes.
pub const MOST_AXES: usize = 2;
/// Ops in one expression.
const MOST_OPS: usize = 64;
/// `varied.wesl`'s `STACK`.
const STACK: usize = 16;
/// `varied.wesl`'s, which stands for infinity.
const ENDLESS: f32 = 1.0e30;
/// Two ops to a vector.
const CODE: usize = MOST_AXES * MOST_OPS / 2;

pub const INPUTS: [&str; 3] = ["x", "y", "z"];

pub fn levels(axes: usize) -> u32 {
    if axes > 1 { 3 } else { 5 }
}

/// Text without its `=`, interned so a setting stays `Copy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Source(&'static str);

impl Source {
    /// `None` when `formula::intern` refuses it.
    pub fn new(text: &str) -> Option<Self> {
        crate::common::formula::intern(text.trim()).map(Source)
    }

    pub fn text(self) -> &'static str {
        self.0
    }

    pub fn read(self) -> Result<Reading, Problem> {
        let program = birdbrain::parse(self.0)
            .and_then(|ast| birdbrain::compile(&ast, &[], &PositionEnv))
            .map_err(Problem::Expression)?;
        if program.ty() != Type::Number {
            return Err(Problem::NotANumber(program.ty()));
        }
        let ops = program.scalar_ops().ok_or(Problem::NotNumbersAlone)?;
        if program.inputs() == 0 {
            return match birdbrain::evaluate(Arc::new(program), Vec::new(), &[]) {
                Ok(Value::Number(n)) => Ok(Reading::Constant(n as f32)),
                Ok(other) => Err(Problem::NotANumber(other.ty())),
                Err(error) => Err(Problem::Expression(error)),
            };
        }
        if ops.len() > MOST_OPS || deepest(&ops) > STACK {
            return Err(Problem::TooLong);
        }
        Ok(Reading::Varies(ops))
    }
}

impl Serialize for Source {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Source {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Source::new(&text).ok_or_else(|| serde::de::Error::custom("an expression too long to keep"))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reading {
    /// It reads no position.
    Constant(f32),
    Varies(Vec<ScalarOp>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    Expression(Error),
    NotANumber(Type),
    /// It uses text, a tuple or a random function.
    NotNumbersAlone,
    TooLong,
}

impl Problem {
    /// `source` is the expression without its `=`.
    pub fn message(&self, source: &str) -> String {
        match self {
            // The `=` before it is the first character typed.
            Problem::Expression(error) => crate::common::expression::message_in(source, error, 2),
            Problem::NotANumber(ty) => {
                crate::get!("editor.material_picker.problem.not_a_number", "type", crate::common::expression::type_name(*ty))
            }
            Problem::NotNumbersAlone => crate::get!("editor.material_picker.problem.not_numbers_alone"),
            Problem::TooLong => crate::get!("editor.material_picker.problem.too_long"),
        }
    }
}

struct PositionEnv;

impl Env for PositionEnv {
    fn input(&self, name: &str) -> Option<u16> {
        INPUTS.iter().position(|input| *input == name).map(|slot| slot as u16)
    }

    fn angles(&self) -> Angles {
        Angles::Degrees
    }

    fn value(&self, _: &str) -> Option<&Value> {
        None
    }

    fn function(&self, _: &str) -> Option<&Arc<Program>> {
        None
    }
}

fn deepest(ops: &[ScalarOp]) -> usize {
    let mut depth = 0usize;
    let mut most = 0;
    for op in ops {
        let pops = match op {
            ScalarOp::Push(_) | ScalarOp::Input(_) => 0,
            ScalarOp::Neg | ScalarOp::Not => 1,
            ScalarOp::Select => 3,
            ScalarOp::Call(_, args) => *args as usize,
            _ => 2,
        };
        depth = depth.saturating_sub(pops) + 1;
        most = most.max(depth);
    }
    most
}

#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    /// The declared range, which the value is clamped to.
    pub min: f32,
    pub max: f32,
    /// Drawn where the expression has no value, such as a square root of a negative.
    pub default: f32,
    pub ops: Vec<ScalarOp>,
}

/// `varied.wesl`'s `Varied`.
#[derive(Clone, Copy, Debug, PartialEq, ShaderType, Reflect)]
pub struct VariedUniform {
    /// `x`: how many parameters vary, 0 drawing the material as it is; `y`: levels of each.
    pub shape: UVec4,
    /// Per parameter: its range in `x` and `y`, its default in `z`.
    pub ranges: [Vec4; MOST_AXES],
    /// Per parameter: how many ops it has. Its first is at [`MOST_OPS`] times its place.
    pub lengths: UVec4,
    /// An op and its operand in `xy`, the next in `zw`.
    pub code: [UVec4; CODE],
}

impl Default for VariedUniform {
    fn default() -> Self {
        VariedUniform { shape: UVec4::ZERO, ranges: [Vec4::ZERO; MOST_AXES], lengths: UVec4::ZERO, code: [UVec4::ZERO; CODE] }
    }
}

impl VariedUniform {
    /// At most [`MOST_AXES`], their ops from [`Source::read`].
    pub fn new(axes: &[Axis]) -> Self {
        let mut uniform = VariedUniform { shape: UVec4::new(axes.len() as u32, levels(axes.len()), 0, 0), ..default() };
        for (place, axis) in axes.iter().take(MOST_AXES).enumerate() {
            uniform.ranges[place] = Vec4::new(axis.min, axis.max, axis.default, 0.0);
            uniform.lengths[place] = axis.ops.len() as u32;
            for (at, op) in axis.ops.iter().take(MOST_OPS).enumerate() {
                let (code, operand) = encoded(*op);
                let at = place * MOST_OPS + at;
                let half = (at % 2) * 2;
                uniform.code[at / 2][half] = code;
                uniform.code[at / 2][half + 1] = operand;
            }
        }
        uniform
    }
}

/// The op's number in `varied.wesl`, and its operand.
fn encoded(op: ScalarOp) -> (u32, u32) {
    match op {
        ScalarOp::Push(n) => (0, (n as f32).clamp(-ENDLESS, ENDLESS).to_bits()),
        ScalarOp::Input(slot) => (1, slot as u32),
        ScalarOp::Neg => (2, 0),
        ScalarOp::Not => (3, 0),
        ScalarOp::Add => (4, 0),
        ScalarOp::Sub => (5, 0),
        ScalarOp::Mul => (6, 0),
        ScalarOp::Div => (7, 0),
        ScalarOp::Rem => (8, 0),
        ScalarOp::Pow => (9, 0),
        ScalarOp::Eq => (10, 0),
        ScalarOp::Ne => (11, 0),
        ScalarOp::Lt => (12, 0),
        ScalarOp::Le => (13, 0),
        ScalarOp::Gt => (14, 0),
        ScalarOp::Ge => (15, 0),
        ScalarOp::And => (16, 0),
        ScalarOp::Or => (17, 0),
        ScalarOp::Select => (18, 0),
        ScalarOp::Call(builtin, args) => (called(builtin), args as u32),
    }
}

fn called(builtin: Builtin) -> u32 {
    match builtin {
        Builtin::Abs => 20,
        Builtin::Sign => 21,
        Builtin::Floor => 22,
        Builtin::Ceil => 23,
        Builtin::Round => 24,
        Builtin::Trunc => 25,
        Builtin::Fract => 26,
        Builtin::Sqrt => 27,
        Builtin::Cbrt => 28,
        Builtin::Exp => 29,
        Builtin::Ln => 30,
        Builtin::Log2 => 31,
        Builtin::Log10 => 32,
        Builtin::Sin => 33,
        Builtin::Cos => 34,
        Builtin::Tan => 35,
        Builtin::SinDegrees => 36,
        Builtin::CosDegrees => 37,
        Builtin::TanDegrees => 38,
        Builtin::Asin => 39,
        Builtin::Acos => 40,
        Builtin::Atan => 41,
        Builtin::Radians => 42,
        Builtin::Degrees => 43,
        Builtin::Pow => 9,
        Builtin::Atan2 => 44,
        Builtin::Hypot => 45,
        Builtin::Step => 46,
        Builtin::Min => 47,
        Builtin::Max => 48,
        Builtin::Clamp => 49,
        Builtin::Lerp => 50,
        Builtin::InverseLerp => 51,
        Builtin::Smoothstep => 52,
        Builtin::Text
        | Builtin::Extend
        | Builtin::Truncate
        | Builtin::Length
        | Builtin::Normalize
        | Builtin::Distance
        | Builtin::Dot
        | Builtin::Cross
        | Builtin::Random
        | Builtin::RandomCircle
        | Builtin::RandomNormal
        | Builtin::RandomNormal2d => unreachable!("scalar_ops refuses {}", builtin.name()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::library::test_device;
    use wgpu::util::DeviceExt;

    fn varies(source: &str) -> Vec<ScalarOp> {
        match Source::new(source).unwrap().read() {
            Ok(Reading::Varies(ops)) => ops,
            other => panic!("{source}: {other:?}"),
        }
    }

    #[test]
    fn an_expression_is_read_as_what_it_can_be_drawn_as() {
        let read = |source: &str| Source::new(source).unwrap().read();
        assert_eq!(read("sin(90) / 2"), Ok(Reading::Constant(0.5)));
        assert!(matches!(read("sin(y)"), Ok(Reading::Varies(_))));
        assert_eq!(read("y > 2"), Err(Problem::NotANumber(Type::Bool)));
        assert_eq!(read("length((x, z))"), Err(Problem::NotNumbersAlone));
        assert_eq!(read("random(y)"), Err(Problem::NotNumbersAlone));
        assert!(matches!(read("story * 2"), Err(Problem::Expression(_))));
        assert_eq!(read(&vec!["y"; 40].join(" + ")), Err(Problem::TooLong));
        let deep = format!("{}y{}", "y + (".repeat(20), ")".repeat(20));
        assert_eq!(read(&deep), Err(Problem::TooLong));
    }

    /// Where birdbrain has no value, the shader draws the default.
    #[test]
    fn the_shader_agrees_with_birdbrain() {
        let sources = [
            "y", "-y", "x + y * z", "x - y", "x / y", "x % 3", "y ^ 2", "y ^ 3", "y ^ 0.5", "2 ^ y", "z ^ -1",
            "if y > 2 or x == 0 then 1 else -1", "if not (y <= 2 and x != 0) then 1 else 2", "if y < 0 then 3 else 4",
            "if y >= 2 then x else z", "abs(x)", "sign(y)", "floor(y)", "ceil(y)", "round(y)", "round(y * 2) / 2",
            "trunc(y)", "fract(y)", "sqrt(y)", "cbrt(y)", "exp(y)", "ln(y)", "log2(y)", "log10(y)", "sin(y * 37)",
            "cos(x * 41)", "tan(y * 20)", "asin(x / 10)", "acos(y / 10)", "atan(y)", "atan2(y, x)", "atan2(x, z)",
            "hypot(x, z)", "radians(y * 40)", "degrees(y / 40)", "step(1, y)", "min(x, y, z)", "max(x, y, z)", "max(y)",
            "clamp(y, -1, 1)", "lerp(x, y, 0.25)", "inverse_lerp(-3, 5, y)", "smoothstep(-2, 4, y)",
            "if y > 0 then sqrt(y) else 0", "1 + 0.3 * sin(y * 40) * cos(x * 10 + z * 25)", "sqrt(-1 - y * y)",
            // A NaN or an infinity partway through.
            "min(sqrt(y), 1)", "min(1, sqrt(y))", "max(sqrt(y), 0)", "max(0, sqrt(y))", "clamp(sqrt(y), 0.25, 1)",
            "max(ln(y), -2)", "min(1 / y, 3)", "max(-1 / y, 3)", "1 / (1 / y)", "0 * sqrt(y)", "0 * (1 / y)",
            "if sqrt(y) > 0 then 1 else 2", "if sqrt(y) != sqrt(y) then 1 else 2", "if sqrt(y) <= 5 then 1 else 2",
            "if 1 / y == 1 / y then 1 else 2", "sqrt(y) ^ 0", "1 ^ sqrt(y)", "0.5 ^ (1 / y)", "(1 / y) ^ -1", "exp(-1 / abs(y))",
            "min(exp(y * 100), 4)", "atan(1 / y)", "atan2(1 / abs(y), x)", "hypot(1 / y, sqrt(y))",
            "step(sqrt(y), 1)", "smoothstep(0, sqrt(y), 1)", "sign(-1 / abs(y))", "5 % (1 / y)", "lerp(0, 1 / y, 0)",
            "sin(1 / y) + 1", "1 / y - 1 / y", "round(y / 0)", "min(1 / abs(y), y) + 1", "max(1 / abs(y), y)",
        ];
        let points: Vec<Vec3> = [-7.25f32, -2.0, -0.5, 0.0, 0.3, 1.0, 2.5, 6.0]
            .into_iter()
            .enumerate()
            .flat_map(|(i, y)| [Vec3::new(i as f32 - 3.0, y, 1.5), Vec3::new(2.5, y, i as f32 * -0.75)])
            .collect();
        const DEFAULT: f32 = 777.0;
        let Some(device) = test_device() else { return };
        let module = {
            let wesl = include_str!("varied.wesl").replace("@group(constants::MATERIAL_BIND_GROUP) @binding(116)", "@group(0) @binding(0)");
            let entry = format!(
                "{wesl}
                @group(0) @binding(1) var<storage, read> points: array<vec4<f32>>;
                @group(0) @binding(2) var<storage, read_write> out: array<f32>;
                @compute @workgroup_size(1)
                fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
                    out[id.x * 2u] = value_at(0u, points[id.x].xyz);
                    out[id.x * 2u + 1u] = value_at(1u, points[id.x].xyz);
                }}"
            );
            device.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(entry.into()) })
        };
        let pipeline = device.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: default(),
            cache: None,
        });
        // In pairs, so the second parameter's ops are read from their own place.
        for pair in sources.windows(2) {
            let axes: Vec<Axis> =
                pair.iter().map(|source| Axis { min: -1e6, max: 1e6, default: DEFAULT, ops: varies(source) }).collect();
            let drawn = run(&device, &pipeline, &VariedUniform::new(&axes), &points);
            for (i, p) in points.iter().enumerate() {
                for (place, source) in pair.iter().enumerate() {
                    let program = birdbrain::compile(&birdbrain::parse(source).unwrap(), &[], &PositionEnv).unwrap();
                    let wanted = match birdbrain::evaluate(Arc::new(program), Vec::new(), &p.to_array().map(f64::from)) {
                        Ok(Value::Number(n)) => n as f32,
                        Ok(other) => panic!("{source} gave {other:?}"),
                        Err(_) => DEFAULT,
                    };
                    let found = drawn[i * 2 + place];
                    assert!((found - wanted).abs() <= 1e-3 * wanted.abs().max(1.0), "{source} at {p}: {found}, not {wanted}");
                }
            }
        }
    }

    fn run(
        device: &texture_graph_gpu::DeviceCtx,
        pipeline: &wgpu::ComputePipeline,
        uniform: &VariedUniform,
        points: &[Vec3],
    ) -> Vec<f32> {
        let mut bytes = bevy::render::render_resource::encase::UniformBuffer::new(Vec::<u8>::new());
        bytes.write(uniform).unwrap();
        let points: Vec<u8> = points.iter().flat_map(|p| p.extend(0.0).to_array()).flat_map(f32::to_le_bytes).collect();
        let size = (points.len() / 16 * 8) as u64;
        let buffer = |contents: &[u8], usage| {
            device.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents, usage })
        };
        let buffers = [
            buffer(&bytes.into_inner(), wgpu::BufferUsages::UNIFORM),
            buffer(&points, wgpu::BufferUsages::STORAGE),
            buffer(&vec![0; size as usize], wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC),
            buffer(&vec![0; size as usize], wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
        ];
        let entries: Vec<wgpu::BindGroupEntry> = buffers[..3]
            .iter()
            .enumerate()
            .map(|(i, buffer)| wgpu::BindGroupEntry { binding: i as u32, resource: buffer.as_entire_binding() })
            .collect();
        let group = device.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut encoder = device.device.create_command_encoder(&default());
        {
            let mut pass = encoder.begin_compute_pass(&default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(points.len() as u32 / 16, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&buffers[2], 0, &buffers[3], 0, size);
        device.submit(encoder.finish());
        buffers[3].slice(..).map_async(wgpu::MapMode::Read, |result| result.unwrap());
        device.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let view = buffers[3].slice(..).get_mapped_range().unwrap();
        view.chunks_exact(4).map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())).collect()
    }
}
