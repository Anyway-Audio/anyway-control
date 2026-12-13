// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reading who a device is, from its device manager, with the controller
//! crate's sans-IO reader.

use aes70_controller::tcp::Client;
use aes70_controller::{Caller, IdentityRead, IdentityReader};

pub use aes70_controller::Identity;

/// Reads the identity from the device manager (object 1): model and
/// version from `GetProduct` (3.22), manufacturer from `GetManufacturer`
/// (3.21), serial and name from 3.3 and 3.4. When 3.22 or 3.21 is refused,
/// as by devices older than AES70-2024, the fields it would have given
/// come from the deprecated `GetModelDescription` (3.6). Errors leave
/// fields empty; a lost connection is for the caller to notice.
pub async fn identity(client: &Client) -> Identity {
    let [product, manufacturer, serial, name] = IdentityRead::FIRST;
    let answers = tokio::join!(
        client.call(product.call()),
        client.call(manufacturer.call()),
        client.call(serial.call()),
        client.call(name.call()),
    );
    let mut reader = IdentityReader::default();
    reader.take(product, answers.0);
    reader.take(manufacturer, answers.1);
    reader.take(serial, answers.2);
    reader.take(name, answers.3);
    if reader.needs_fallback() {
        let fallback = IdentityRead::ModelDescription;
        reader.take(fallback, client.call(fallback.call()).await);
    }
    reader.identity().clone()
}
