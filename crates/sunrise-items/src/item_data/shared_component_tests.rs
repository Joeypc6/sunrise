use super::*;
use crate::item_nbt::{item_from_nbt, item_to_nbt};
use mod_vocab::Component;
use mod_vocab::testing::{FakeHost, with_shared_components};

struct Charge;
impl Component for Charge {
    type Value = i32;
    fn id(&self) -> &str {
        CHARGE
    }
    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(value) => Some(*value),
            _ => None,
        }
    }
    fn encode(&self, value: i32) -> Tag {
        Tag::Int(value)
    }
}

const CHARGE: &str = "test:charge";
const PLAIN: &str = "test:plain";

fn charged(count: u32, value: i32) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:stone", count);
    let data = stack.data_mut();
    data.set_other(CHARGE, Some(Tag::Int(value)));
    data.set_other(PLAIN, Some(Tag::Int(9)));
    stack
}

fn charge(stack: &ItemStack) -> Option<Tag> {
    stack.data()?.value(CHARGE).map(Cow::into_owned)
}

fn set_in_place(stack: &ItemStack, value: i32) {
    let shared = stack.data().unwrap().shared().get(CHARGE).unwrap();
    shared
        .mutate(&mut FakeHost::new(), &Charge, |charge| *charge = value)
        .unwrap();
}

#[test]
fn every_copy_of_a_stack_shares_the_value_and_compares_equal_after_a_change() {
    with_shared_components(&[CHARGE], || {
        let mut stack = charged(4, 1);
        let sent = stack.clone();
        let taken = stack.split_off(1);
        let mut chest = ItemStack::new("minecraft:chest", 1);
        chest.data_mut().container.push((0, stack.clone()));
        set_in_place(&stack, 2);
        for copy in [&sent, &taken, &chest.data().unwrap().container[0].1] {
            assert_eq!(charge(copy), Some(Tag::Int(2)));
        }
        assert!(sent.same_item_same_components(&stack));
        assert_eq!(sent.merge_kind(), stack.merge_kind());

        let mut anew = stack.clone();
        anew.data_mut().set_other(CHARGE, Some(Tag::Int(3)));
        assert_eq!(charge(&stack), Some(Tag::Int(2)));
        assert!(!anew.same_item_same_components(&stack));
        anew.data_mut().set_other(CHARGE, Some(Tag::Int(2)));
        assert!(anew.same_item_same_components(&stack));
        assert_eq!(anew.merge_kind(), stack.merge_kind());
    });
}

#[test]
fn a_component_that_did_not_opt_in_stays_a_value_of_its_stack() {
    with_shared_components(&[CHARGE], || {
        let stack = charged(1, 1);
        assert!(stack.data().unwrap().shared().get(PLAIN).is_none());
        let mut copy = stack.clone();
        copy.data_mut().set_other(PLAIN, Some(Tag::Int(10)));
        assert_eq!(stack.data().unwrap().other(PLAIN), Some(&Tag::Int(9)));
        assert_ne!(copy, stack);
    });
    with_shared_components(&[], || {
        let stack = charged(1, 1);
        assert!(stack.data().unwrap().shared().is_empty());
        assert_eq!(stack.data().unwrap().other(CHARGE), Some(&Tag::Int(1)));
    });
}

#[test]
fn a_save_writes_the_value_as_it_is_and_a_load_starts_a_new_one() {
    with_shared_components(&[CHARGE], || {
        let items = crate::items::Items::default();
        let mut chest = ItemStack::new("minecraft:chest", 1);
        let stack = charged(1, 1);
        chest.data_mut().container.push((0, stack.clone()));
        set_in_place(&stack, 2);
        let saved = item_to_nbt(&chest, &items);
        let loaded = item_from_nbt(&saved).unwrap();
        assert_eq!(loaded, chest);
        set_in_place(&stack, 3);
        assert_eq!(
            charge(&loaded.data().unwrap().container[0].1),
            Some(Tag::Int(2))
        );
        assert_eq!(item_to_nbt(&loaded, &items), saved);
        assert_ne!(item_to_nbt(&chest, &items), saved);
    });
}

#[test]
fn removing_and_editing_named_components_moves_the_shared_value() {
    with_shared_components(&[CHARGE], || {
        let mut stack = charged(1, 1);
        assert!(stack.data().unwrap().sets_component(CHARGE));
        let mut visited = Vec::new();
        ingredient_components::visit_components(&stack, |id| visited.push(id.to_owned()));
        visited.sort();
        assert_eq!(visited, [CHARGE, PLAIN]);

        let source = charged(1, 5);
        stack.apply_component_fields_from(source.clone(), [CHARGE].into_iter());
        set_in_place(&source, 6);
        assert_eq!(charge(&stack), Some(Tag::Int(6)));
        assert!(ingredient_components::stored_component_equal(
            CHARGE, &stack, &source
        ));

        stack.data_mut().set_other(CHARGE, None);
        assert_eq!(charge(&stack), None);
        assert!(!stack.data().unwrap().sets_component(CHARGE));
        assert!(!ingredient_components::stored_component_equal(
            CHARGE, &stack, &source
        ));
    });
}

#[test]
fn an_instance_identity_that_is_shared_is_ignored_for_stacking_and_stripped_by_a_split() {
    with_shared_components(&[CHARGE], || {
        with_instance_identity_components_for_tests(&[CHARGE], || {
            let mut a = charged(2, 1);
            let b = charged(2, 2);
            assert!(a.same_item_same_components(&b));
            assert_eq!(a.merge_kind(), b.merge_kind());
            assert_ne!(a, b);
            let taken = a.split_off(1);
            assert_eq!((charge(&taken), charge(&a)), (None, Some(Tag::Int(1))));
        });
    });
}

#[test]
fn a_change_in_place_outdates_the_bytes_a_stack_arrived_as() {
    with_shared_components(&[CHARGE], || {
        let mut bundle = ItemStack::new("minecraft:bundle", 1);
        let held = charged(1, 1);
        bundle.data_mut().bundle_contents.push(held.clone());
        let received = |stack: &ItemStack| {
            let mut out = stack.clone();
            out.data_mut().wire = Wire::new(stack.clone(), Arc::from(&b"patch"[..]));
            out
        };
        for stack in [received(&held), received(&bundle)] {
            assert!(stack.wire_patch().is_some());
        }
        let (held_received, bundle_received) = (received(&held), received(&bundle));
        set_in_place(&held, 2);
        assert!(held_received.wire_patch().is_none());
        assert!(bundle_received.wire_patch().is_none());
    });
}
