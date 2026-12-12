use aes70_model::object_numbers as n;

#[test]
fn manager_numbers() {
    assert_eq!(n::DEVICE_MANAGER, 1);
    assert_eq!(n::SUBSCRIPTION_MANAGER, 4);
    assert_eq!(aes70_model::ROOT_BLOCK_ONO, 100);
}
