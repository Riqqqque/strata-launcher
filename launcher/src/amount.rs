//! Reads and writes the amounts next to sliders, so "6 GB", "6144mb" and "6,5" all mean what the player expects.

const GB: f64 = 1024.0;

/// A typed amount of memory in GB. Without a unit, small numbers are GB and big ones MB.
pub fn memory(text: &str) -> Option<f32> {
    let (number, unit) = split(text)?;
    let mb = match unit.as_str() {
        "" if number < 128.0 => number * GB,
        "" | "m" | "mb" | "mib" | "megabyte" | "megabytes" => number,
        "g" | "gb" | "gib" | "gigabyte" | "gigabytes" | "gig" | "gigs" => number * GB,
        "k" | "kb" | "kib" | "kilobyte" | "kilobytes" => number / GB,
        "t" | "tb" | "tib" | "terabyte" | "terabytes" => number * GB * GB,
        _ => return None,
    };
    Some((mb.round() / GB) as f32)
}

pub fn percent(text: &str) -> Option<f32> {
    let (number, unit) = split(text)?;
    ["", "%", "percent"].contains(&unit.as_str()).then_some(number.round() as f32)
}

fn split(text: &str) -> Option<(f64, String)> {
    let text = text.trim().to_lowercase().replace(',', ".");
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let number: f64 = text[..end].parse().ok()?;
    number.is_finite().then(|| (number, text[end..].trim().trim_end_matches('.').to_string()))
}

/// GB where that is a short number, MB otherwise.
pub fn show_memory(gb: f32) -> String {
    let mb = (gb as f64 * GB).round();
    if mb % 256.0 == 0.0 { format!("{} GB", mb / GB) } else { format!("{mb} MB") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_memory_takes_any_unit() {
        let all = [
            ("6", 6.0),
            ("6 GB", 6.0),
            ("6gb", 6.0),
            ("6144", 6.0),
            ("6144 MB", 6.0),
            (" 6,5 g ", 6.5),
            ("4.25gb", 4.25),
            ("3000mb", 3000.0 / 1024.0),
            ("4194304 kb", 4.0),
        ];
        for (text, gb) in all {
            let got = memory(text).unwrap();
            assert!((got - gb).abs() < 0.02, "{text}: {got}");
        }
        for bad in ["", "gb", "abc", "4 cats", "-3", "1.2.3"] {
            assert_eq!(memory(bad), None, "{bad}");
        }
    }
    #[test]
    fn memory_reads_back_what_it_shows() {
        for mb in [1024, 1280, 2248, 3000, 4096, 4608, 6500, 23552] {
            let gb = mb as f32 / 1024.0;
            assert_eq!((memory(&show_memory(gb)).unwrap() * 1024.0).round() as i32, mb);
        }
        assert_eq!((show_memory(4.5), show_memory(3000.0 / 1024.0)), ("4.5 GB".into(), "3000 MB".into()));
    }
    #[test]
    fn typed_percent() {
        assert_eq!((percent("85"), percent("85 %"), percent("85mb")), (Some(85.0), Some(85.0), None));
    }
}
