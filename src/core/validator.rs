use crate::core::models::{AssetReport, TargetProfile, ValidationResult};

/// Objects larger than this are almost always exported in centimeters or millimeters.
const SUSPICIOUS_LARGE_METERS: f32 = 100.0;
/// Objects smaller than this are almost always exported in meters but authored in millimeters.
const SUSPICIOUS_SMALL_METERS: f32 = 0.001;

/// Checks a report against a target profile's budget.
///
/// Errors fail validation. Warnings (scale problems, geometry anomalies) do not.
pub fn validate_report(report: &AssetReport, profile: TargetProfile) -> ValidationResult {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if report.triangles == 0 {
        errors.push("asset contains no triangles".to_string());
    }

    let max_tris = profile.max_triangles();
    if report.triangles > max_tris {
        errors.push(format!(
            "triangle count {} exceeds {} limit of {}",
            report.triangles,
            profile.name(),
            max_tris
        ));
    }

    let max_tex = profile.max_texture_size();
    for tex in &report.textures {
        if tex.width.max(tex.height) > max_tex {
            errors.push(format!(
                "texture '{}' is {}x{}, {} limit is {}px",
                tex.name,
                tex.width,
                tex.height,
                profile.name(),
                max_tex
            ));
        }
    }

    let dims = report.bounding_box.dimensions_meters;
    let largest = report.bounding_box.largest_dimension();
    if let Some(max_dim) = profile.max_dimensions_meters()
        && largest > max_dim
    {
        errors.push(format!(
            "largest dimension {largest:.3} m exceeds limit of {max_dim} m"
        ));
    }
    if report.triangles > 0 {
        if dims.iter().any(|d| *d > SUSPICIOUS_LARGE_METERS) {
            warnings.push(format!(
                "dimensions {:.3} x {:.3} x {:.3} m exceed {SUSPICIOUS_LARGE_METERS} m: likely exported in centimeters or millimeters",
                dims[0], dims[1], dims[2]
            ));
        }
        if largest < SUSPICIOUS_SMALL_METERS {
            warnings.push(format!(
                "largest dimension {largest} m is below {SUSPICIOUS_SMALL_METERS} m: likely a unit scale error on export"
            ));
        }
    }

    warnings.extend(report.anomalies.iter().cloned());

    ValidationResult {
        passed: errors.is_empty(),
        target: profile.name().to_string(),
        errors,
        warnings,
        report: report.clone(),
    }
}
