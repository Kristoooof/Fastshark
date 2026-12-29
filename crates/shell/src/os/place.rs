//! Where the computer is, as the location service of Windows knows it. The
//! user may have switched that off for all programs.

use fastshark_engine::capture::Why;
use windows::Devices::Geolocation::{Geolocator, PositionAccuracy};
use windows::Foundation::IReference;
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Error;

fn why(e: &Error) -> Why {
    if e.code() == E_ACCESSDENIED { Why::Denied } else { Why::Missing }
}

pub fn finder(exact: bool) -> Result<super::Finder, Why> {
    // SAFETY: this thread belongs to us.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let g = Geolocator::new().map_err(|e| why(&e))?;
    if exact {
        let _ = g.SetDesiredAccuracy(PositionAccuracy::High);
    }
    Ok(Box::new(move || ask(&g).map_err(|e| why(&e))))
}

#[allow(deprecated)]
fn ask(g: &Geolocator) -> windows::core::Result<String> {
    let c = g.GetGeopositionAsync()?.join()?.Coordinate()?;
    let maybe = |v: windows::core::Result<IReference<f64>>| {
        let v = v.and_then(|v| v.Value()).ok().filter(|v| v.is_finite());
        v.map_or(String::new(), |v| v.to_string())
    };
    let (height, about, way, speed) =
        (maybe(c.Altitude()), maybe(c.AltitudeAccuracy()), maybe(c.Heading()), maybe(c.Speed()));
    Ok(format!("{},{},{},{height},{about},{way},{speed}", c.Latitude()?, c.Longitude()?, c.Accuracy()?))
}
