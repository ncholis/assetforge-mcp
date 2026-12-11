use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

use assetforge_mcp::core::{
    self, AssetReport, OptimizeOptions, OptimizeResult, TargetProfile, ValidationResult,
};

#[derive(Debug, Parser)]
#[command(
    name = "assetforge-mcp",
    version,
    about = "Inspect, validate and optimize 3D assets (.glb, .gltf, .obj). CLI and MCP server."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print geometry, bounds, materials, textures and anomalies.
    Inspect {
        file: PathBuf,
        /// Print the raw report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check an asset against a platform budget. Exit code 0 = pass, 1 = fail.
    Validate {
        file: PathBuf,
        #[arg(long, short)]
        target: Target,
        /// Print the raw result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Simplify meshes, downscale textures, write a .glb.
    Optimize {
        input: PathBuf,
        /// Output .glb path.
        #[arg(long, short)]
        output: PathBuf,
        /// Fraction of triangles to keep (0.05-1.0).
        #[arg(long, default_value_t = 0.5)]
        ratio: f32,
        /// Max geometric error relative to mesh size.
        #[arg(long, default_value_t = 0.01)]
        error: f32,
        /// Downscale textures larger than this many pixels.
        #[arg(long = "max-texture")]
        max_texture: Option<u32>,
        /// Reach --ratio even if it deforms the shape (ignores --error).
        #[arg(long)]
        aggressive: bool,
    },
    /// Run the MCP server on stdio.
    Serve,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Target {
    Roblox,
    Threejs,
    Unity,
}

impl From<Target> for TargetProfile {
    fn from(t: Target) -> Self {
        match t {
            Target::Roblox => TargetProfile::Roblox,
            Target::Threejs => TargetProfile::ThreeJs,
            Target::Unity => TargetProfile::Unity,
        }
    }
}

pub async fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Inspect { file, json } => {
            let report = core::inspect_file(&file)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_report(&report);
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Validate { file, target, json } => {
            let report = core::inspect_file(&file)?;
            let result = core::validate_report(&report, target.into());
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print_validation(&result);
            }
            Ok(if result.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Command::Optimize {
            input,
            output,
            ratio,
            error,
            max_texture,
            aggressive,
        } => {
            let opts = OptimizeOptions {
                target_ratio: ratio,
                target_error: error,
                max_texture_size: max_texture,
                aggressive,
            };
            let result = core::optimize_file(&input, &output, opts)?;
            print_optimize(&result);
            Ok(ExitCode::SUCCESS)
        }
        Command::Serve => {
            assetforge_mcp::mcp::serve_stdio().await?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn print_report(r: &AssetReport) {
    let b = &r.bounding_box;
    println!("{}", r.path);
    println!();
    row("format", &r.format.to_string());
    row(
        "size",
        &format!(
            "{} ({} bytes)",
            human_bytes(r.file_size_bytes),
            thousands(r.file_size_bytes as usize)
        ),
    );
    row("meshes", &thousands(r.meshes));
    row("materials", &thousands(r.materials));
    row("vertices", &thousands(r.vertices));
    row("triangles", &thousands(r.triangles));
    row(
        "dimensions",
        &format!(
            "{:.3} x {:.3} x {:.3} m",
            b.dimensions_meters[0], b.dimensions_meters[1], b.dimensions_meters[2]
        ),
    );
    row("bounds min", &vec3(b.min));
    row("bounds max", &vec3(b.max));
    println!();
    if r.textures.is_empty() {
        println!("textures    none");
    } else {
        println!("textures    {}", r.textures.len());
        let w = r.textures.iter().map(|t| t.name.len()).max().unwrap_or(0);
        for t in &r.textures {
            println!(
                "  {:<w$}  {:>11}  {}",
                t.name,
                format!("{}x{}", t.width, t.height),
                t.mime_type
            );
        }
    }
    println!();
    if r.anomalies.is_empty() {
        println!("anomalies   none");
    } else {
        println!("anomalies   {}", r.anomalies.len());
        for a in &r.anomalies {
            println!("  - {a}");
        }
    }
}

fn print_validation(v: &ValidationResult) {
    let status = if v.passed { "PASS" } else { "FAIL" };
    println!("{status}  {}  (target: {})", v.report.path, v.target);
    println!();
    let profile: Option<TargetProfile> = v.target.parse().ok();
    if let Some(p) = &profile {
        row(
            "triangles",
            &format!(
                "{} / {}",
                thousands(v.report.triangles),
                thousands(p.max_triangles())
            ),
        );
        let largest = v
            .report
            .textures
            .iter()
            .map(|t| t.width.max(t.height))
            .max()
            .unwrap_or(0);
        row(
            "texture px",
            &format!("{} / {}", largest, p.max_texture_size()),
        );
    }
    for e in &v.errors {
        println!("  error     {e}");
    }
    for w in &v.warnings {
        println!("  warning   {w}");
    }
}

fn print_optimize(o: &OptimizeResult) {
    println!("{} -> {}", o.input_path, o.output_path);
    println!();
    row(
        "triangles",
        &format!(
            "{} -> {}  (-{:.1}%)",
            thousands(o.original_triangles),
            thousands(o.optimized_triangles),
            o.reduction_percent
        ),
    );
    row(
        "size",
        &format!(
            "{} -> {}",
            human_bytes(o.original_size_bytes),
            human_bytes(o.optimized_size_bytes)
        ),
    );
    if !o.target_reached {
        println!();
        println!("note: stopped above the target ratio. Raise --error, or add --aggressive.");
    }
}

fn row(label: &str, value: &str) {
    println!("{label:<11} {value}");
}

fn vec3(v: [f32; 3]) -> String {
    format!("[{:.3}, {:.3}, {:.3}]", v[0], v[1], v[2])
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
    }
}
