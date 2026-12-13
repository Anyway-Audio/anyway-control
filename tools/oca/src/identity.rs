//! Reading who a device is, from its device manager.

use aes70_controller::generated::calls::oca_device_manager;
use aes70_controller::model::object_numbers::DEVICE_MANAGER;
use aes70_controller::tcp::Client;
use aes70_controller::{Caller, Error};

/// A device's identity; a field the device did not give is empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The device name (`GetDeviceName`, 3.4).
    pub name: String,
    pub model: String,
    pub manufacturer: String,
    /// `GetSerialNumber` (3.3).
    pub serial: String,
    pub version: String,
}

/// The device refused the method (as a device without it does), rather
/// than not answering.
fn refused<T>(result: &Result<T, Error>) -> bool {
    matches!(result, Err(Error::Status(_) | Error::UnknownStatus(_)))
}

/// Reads the identity from the device manager (object 1): model and
/// version from `GetProduct` (3.22), manufacturer from `GetManufacturer`
/// (3.21), serial and name from 3.3 and 3.4. When 3.22 or 3.21 is refused,
/// as by devices older than AES70-2024, the fields it would have given
/// come from the deprecated `GetModelDescription` (3.6). Errors leave
/// fields empty; a lost connection is for the caller to notice.
pub async fn identity(client: &Client) -> Identity {
    let dm = DEVICE_MANAGER;
    let (product, manufacturer, serial, name) = tokio::join!(
        client.call(oca_device_manager::get_product(dm)),
        client.call(oca_device_manager::get_manufacturer(dm)),
        client.call(oca_device_manager::get_serial_number(dm)),
        client.call(oca_device_manager::get_device_name(dm)),
    );
    let (no_product, no_manufacturer) = (refused(&product), refused(&manufacturer));
    let mut id = Identity {
        name: name.unwrap_or_default(),
        serial: serial.unwrap_or_default(),
        manufacturer: manufacturer.map(|m| m.name).unwrap_or_default(),
        ..Identity::default()
    };
    if let Ok(p) = product {
        id.model = p.name;
        id.version = p.revision_level;
    }
    if no_product || no_manufacturer {
        if let Some((manufacturer, model, version)) = model_description(client).await {
            if no_product {
                id.model = model;
                id.version = version;
            }
            if no_manufacturer {
                id.manufacturer = manufacturer;
            }
        }
    }
    id
}

/// Manufacturer, model and version from the deprecated
/// `GetModelDescription` (3.6), if the device answers it.
#[allow(deprecated)]
async fn model_description(client: &Client) -> Option<(String, String, String)> {
    let d = client
        .call(oca_device_manager::get_model_description(DEVICE_MANAGER))
        .await
        .ok()?;
    Some((d.manufacturer, d.name, d.version))
}
