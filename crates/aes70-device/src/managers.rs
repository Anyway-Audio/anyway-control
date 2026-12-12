use crate::generated::{OcaDeviceManager, OcaManager, OcaRoot};
use crate::{impl_object, Context, DeviceInfo};
use aes70_model::{
    oca_device_manager, OcaClassID, OcaDeviceGenericState, OcaDeviceOperationalState,
    OcaManagerDescriptor, OcaManufacturer, OcaProduct, OcaResetCause, OcaStatus, OcaString,
    OcaUint16, OCA_MANAGER,
};
use alloc::string::String;
use alloc::vec::Vec;

/// What `GetOcaVersion` answers. Provisional: the model gives no number for
/// its edition.
const OCA_VERSION: OcaUint16 = 3;

/// The ready-made `OcaDeviceManager`, always present at
/// `object_numbers::DEVICE_MANAGER`, filled in from [`DeviceInfo`].
#[derive(Debug)]
pub struct DeviceManager {
    info: DeviceInfo,
}

impl DeviceManager {
    pub(crate) fn new(info: DeviceInfo) -> DeviceManager {
        DeviceManager { info }
    }
}

impl OcaRoot for DeviceManager {}
impl OcaManager for DeviceManager {}

impl OcaDeviceManager for DeviceManager {
    fn get_oca_version(&mut self, _cx: &mut Context<'_>) -> Result<OcaUint16, OcaStatus> {
        Ok(OCA_VERSION)
    }

    fn get_serial_number(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(self.info.serial.clone())
    }

    fn get_device_name(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(self.info.name.clone())
    }

    fn set_device_name(&mut self, cx: &mut Context<'_>, name: OcaString) -> Result<(), OcaStatus> {
        if name != self.info.name {
            cx.property_changed(oca_device_manager::PROP_DEVICE_NAME, &name);
            self.info.name = name;
        }
        Ok(())
    }

    fn get_device_role(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(String::new())
    }

    fn get_reset_cause(&mut self, _cx: &mut Context<'_>) -> Result<OcaResetCause, OcaStatus> {
        Ok(OcaResetCause::PowerOn)
    }

    fn get_message(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(String::new())
    }

    /// The managers in the tree, by object number; a manager's name is its
    /// role.
    fn get_managers(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Result<Vec<OcaManagerDescriptor>, OcaStatus> {
        let tree = cx.tree();
        Ok(tree
            .objects()
            .filter_map(|ono| {
                let class = tree.class(ono).filter(|c| c.is_a(&OCA_MANAGER))?;
                Some(OcaManagerDescriptor {
                    object_number: ono,
                    name: tree.role(ono).unwrap_or_default().into(),
                    class_id: OcaClassID::from(class.class_id),
                    class_version: class.version,
                })
            })
            .collect())
    }

    fn get_manufacturer(&mut self, _cx: &mut Context<'_>) -> Result<OcaManufacturer, OcaStatus> {
        Ok(OcaManufacturer {
            name: self.info.manufacturer.clone(),
            organization_id: [0; 3],
            website: String::new(),
            business_contact: String::new(),
            technical_contact: String::new(),
        })
    }

    fn get_product(&mut self, _cx: &mut Context<'_>) -> Result<OcaProduct, OcaStatus> {
        Ok(OcaProduct {
            name: self.info.model.clone(),
            model_id: self.info.model.clone(),
            revision_level: self.info.version.clone(),
            brand_name: self.info.manufacturer.clone(),
            uuid: String::new(),
            description: String::new(),
        })
    }

    fn get_operational_state(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaDeviceOperationalState, OcaStatus> {
        Ok(OcaDeviceOperationalState {
            generic: OcaDeviceGenericState::NormalOperation,
            details: Vec::new(),
        })
    }
}

impl_object!(
    DeviceManager,
    OcaDeviceManager,
    aes70_model::OCA_DEVICE_MANAGER
);
