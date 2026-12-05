//! WebGPU-spelled formats and enums. An unknown spelling is an `Err` that lists the accepted values.

fn parse_enum<T: Copy>(what: &str, s: &str, table: &[(&str, T)]) -> Result<T, String> {
    for (name, v) in table {
        if *name == s {
            return Ok(*v);
        }
    }
    let accepted: Vec<&str> = table.iter().map(|(n, _)| *n).collect();
    Err(format!("unknown {} `{}`; accepted: {}", what, s, accepted.join(", ")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    R32Uint,
    Rgba32Float,
    Depth32Float,
    Rgba8Unorm,
    Rgba8UnormSrgb,
    R32Float,
}

const FORMATS: [(&str, Format); 6] = [
    ("r32uint", Format::R32Uint),
    ("rgba32float", Format::Rgba32Float),
    ("depth32float", Format::Depth32Float),
    ("rgba8unorm", Format::Rgba8Unorm),
    ("rgba8unorm-srgb", Format::Rgba8UnormSrgb),
    ("r32float", Format::R32Float),
];

impl Format {
    pub fn parse(s: &str) -> Result<Format, String> {
        parse_enum("texture format", s, &FORMATS)
    }
    pub fn name(self) -> &'static str {
        FORMATS.iter().find(|(_, f)| *f == self).map(|(n, _)| *n).unwrap_or("?")
    }
    pub fn bytes_per_texel(self) -> u32 {
        match self {
            Format::Rgba32Float => 16,
            _ => 4,
        }
    }
    pub fn is_depth(self) -> bool {
        self == Format::Depth32Float
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexFormat {
    Float32,
    Float32x2,
    Float32x3,
    Float32x4,
    Uint32,
    Uint32x2,
    Uint32x3,
    Uint32x4,
}

const VERTEX_FORMATS: [(&str, VertexFormat); 8] = [
    ("float32", VertexFormat::Float32),
    ("float32x2", VertexFormat::Float32x2),
    ("float32x3", VertexFormat::Float32x3),
    ("float32x4", VertexFormat::Float32x4),
    ("uint32", VertexFormat::Uint32),
    ("uint32x2", VertexFormat::Uint32x2),
    ("uint32x3", VertexFormat::Uint32x3),
    ("uint32x4", VertexFormat::Uint32x4),
];

impl VertexFormat {
    pub fn size(self) -> u64 {
        match self {
            VertexFormat::Float32 | VertexFormat::Uint32 => 4,
            VertexFormat::Float32x2 | VertexFormat::Uint32x2 => 8,
            VertexFormat::Float32x3 | VertexFormat::Uint32x3 => 12,
            VertexFormat::Float32x4 | VertexFormat::Uint32x4 => 16,
        }
    }
}

/// `"float32x3,float32x3,float32x2"` -> one interleaved buffer's attributes, in order.
pub fn parse_vertex_layout(s: &str) -> Result<Vec<VertexFormat>, String> {
    let mut out = Vec::new();
    for part in s.split(',') {
        out.push(parse_enum("vertex format", part.trim(), &VERTEX_FORMATS)?);
    }
    if out.is_empty() {
        return Err("vertex layout is empty".to_string());
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topology {
    TriangleList,
    TriangleStrip,
    LineList,
    PointList,
}

impl Topology {
    pub fn parse(s: &str) -> Result<Topology, String> {
        parse_enum(
            "topology",
            s,
            &[
                ("triangle-list", Topology::TriangleList),
                ("triangle-strip", Topology::TriangleStrip),
                ("line-list", Topology::LineList),
                ("point-list", Topology::PointList),
            ],
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cull {
    None,
    Front,
    Back,
}

impl Cull {
    pub fn parse(s: &str) -> Result<Cull, String> {
        parse_enum("cull mode", s, &[("none", Cull::None), ("front", Cull::Front), ("back", Cull::Back)])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Linear,
}

impl Filter {
    pub fn parse(s: &str) -> Result<Filter, String> {
        parse_enum("filter", s, &[("nearest", Filter::Nearest), ("linear", Filter::Linear)])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    ClampToEdge,
    Repeat,
    MirrorRepeat,
}

impl Address {
    pub fn parse(s: &str) -> Result<Address, String> {
        parse_enum(
            "address mode",
            s,
            &[
                ("clamp-to-edge", Address::ClampToEdge),
                ("repeat", Address::Repeat),
                ("mirror-repeat", Address::MirrorRepeat),
            ],
        )
    }
}
