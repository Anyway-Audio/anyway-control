// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! AMWA's class and datatype descriptors, compiled in: the models of
//! MS-05-02 (tag `v1.0.0`) and of the monitoring control feature set.
//!
//! The files are AMWA's, unchanged, under the Apache License 2.0; each
//! folder of `schemas/` keeps AMWA's `LICENSE` and `NOTICE`. The test
//! `the_descriptor_tables_list_every_file` (tests/ncp.rs) fails when a
//! file and these tables differ.

/// The licence of the descriptors: the Apache License 2.0, as AMWA ships
/// it with MS-05-02 `v1.0.0`.
pub const LICENSE: &str = include_str!("../../schemas/ms-05-02-v1.0.0/LICENSE");
/// AMWA's NOTICE for the descriptors (MS-05-02 `v1.0.0`).
pub const NOTICE: &str = include_str!("../../schemas/ms-05-02-v1.0.0/NOTICE");

/// The control class descriptors, one JSON text each.
pub const CLASSES: &[&str] = &[
    include_str!("../../schemas/ms-05-02-v1.0.0/classes/1.1.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/classes/1.2.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/classes/1.3.1.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/classes/1.3.2.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/classes/1.3.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/classes/1.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/classes/1.2.2.1.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/classes/1.2.2.2.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/classes/1.2.2.json"),
];
/// The datatype descriptors, one JSON text each.
pub const DATATYPES: &[&str] = &[
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcBlockMemberDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcClassDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcClassId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDatatypeDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDatatypeDescriptorEnum.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDatatypeDescriptorPrimitive.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDatatypeDescriptorStruct.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDatatypeDescriptorTypeDef.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDatatypeType.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDeviceGenericState.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcDeviceOperationalState.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcElementId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcEnumItemDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcEventDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcEventId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcFieldDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcManufacturer.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResult.json"),
    include_str!(
        "../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResultBlockMemberDescriptors.json"
    ),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResultClassDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResultDatatypeDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResultError.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResultId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResultLength.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodResultPropertyValue.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcMethodStatus.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcName.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcOid.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcOrganizationId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcParameterConstraints.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcParameterConstraintsNumber.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcParameterConstraintsString.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcParameterDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcProduct.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcPropertyChangeType.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcPropertyChangedEventData.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcPropertyConstraints.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcPropertyConstraintsNumber.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcPropertyConstraintsString.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcPropertyDescriptor.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcPropertyId.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcRegex.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcResetCause.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcRolePath.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcTimeInterval.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcTouchpoint.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcTouchpointNmos.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcTouchpointNmosChannelMapping.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcTouchpointResource.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcTouchpointResourceNmos.json"),
    include_str!(
        "../../schemas/ms-05-02-v1.0.0/datatypes/NcTouchpointResourceNmosChannelMapping.json"
    ),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcUri.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcUuid.json"),
    include_str!("../../schemas/ms-05-02-v1.0.0/datatypes/NcVersionCode.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/datatypes/NcConnectionStatus.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/datatypes/NcCounter.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/datatypes/NcEssenceStatus.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/datatypes/NcLinkStatus.json"),
    include_str!(
        "../../schemas/control-feature-sets-monitoring/datatypes/NcMethodResultCounters.json"
    ),
    include_str!("../../schemas/control-feature-sets-monitoring/datatypes/NcOverallStatus.json"),
    include_str!("../../schemas/control-feature-sets-monitoring/datatypes/NcStreamStatus.json"),
    include_str!(
        "../../schemas/control-feature-sets-monitoring/datatypes/NcSynchronizationStatus.json"
    ),
    include_str!(
        "../../schemas/control-feature-sets-monitoring/datatypes/NcTransmissionStatus.json"
    ),
];
