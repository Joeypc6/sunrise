use super::*;

#[test]
fn crafting_remainder_consumption_and_quick_move() {
    use crate::crafting::{CraftingRemainder, Ingredient, Recipe, Template};
    struct Tool;
    impl CraftingRemainder for Tool {
        fn crafting_remainder(&self, s: &ItemStack) -> Option<ItemStack> {
            (s.damage < 4).then(|| ItemStack {
                count: 1,
                damage: s.damage + 1,
                ..s.clone()
            })
        }
    }
    bare_env(|base| {
        let mut recipes = Recipes::empty();
        recipes.crafting.push((
            "tool".into(),
            Recipe::Shapeless {
                ingredients: vec![Ingredient::of(vec!["test:tool".into()])],
                result: Template {
                    item: Some("test:result".into()),
                    count: 1,
                    damage: 0,
                    extra: None,
                    components: None,
                },
            },
        ));
        let env = Env {
            recipes: &recipes,
            crafting_remainder: Some(&Tool),
            ..*base
        };
        for (kind, cell) in [(Kind::Crafting, 4), (Kind::Inventory, 3)] {
            let mut menu = Menu::new(kind);
            menu.set_slot(
                &env,
                cell + 1,
                Some(ItemStack {
                    damage: 2,
                    ..ItemStack::new("test:tool", 1)
                }),
            );
            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            assert_eq!(
                menu.slot(cell + 1).map(|s| (s.damage, s.count)),
                Some((3, 1))
            );
            menu.carried = None;
            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            assert_eq!(
                menu.slot(cell + 1).map(|s| (s.damage, s.count)),
                Some((4, 1))
            );
            menu.carried = None;
            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            assert!(menu.slot(cell + 1).is_none());
            let mut menu = Menu::new(kind);
            menu.set_slot(
                &env,
                cell + 1,
                Some(ItemStack {
                    damage: 2,
                    ..ItemStack::new("test:tool", 1)
                }),
            );
            menu.click(&env, 0, 0, Input::QuickMove).unwrap();
            assert!(menu.slot(cell + 1).is_none());
            assert_eq!(
                menu.containers[PLAYER]
                    .iter()
                    .flatten()
                    .filter(|s| &*s.item == "test:result")
                    .map(|s| s.count)
                    .sum::<u32>(),
                3
            );
        }
    });
}

#[test]
fn registered_kind_shift_click_asks_once_per_pre_take_grid() {
    crate::crafting::mod_kinds::tests::with_recipe(0, |recipes, calls| {
        bare_env(|base| {
            let env = Env {
                recipes: &recipes,
                ..*base
            };
            for kind in [Kind::Inventory, Kind::Crafting] {
                calls.lock().unwrap().clear();
                let mut menu = Menu::new(kind);
                menu.set_slot(&env, 1, Some(ItemStack::new("test:input", 2)));
                menu.click(&env, 0, 0, Input::QuickMove).unwrap();
                assert!(menu.slot(1).is_none());
                assert_eq!(
                    menu.containers[PLAYER]
                        .iter()
                        .flatten()
                        .filter(|s| &*s.item == "test:output")
                        .map(|s| s.count)
                        .sum::<u32>(),
                    6
                );
                let counts: Vec<_> = calls.lock().unwrap().iter().map(|grid| grid[0]).collect();
                assert_eq!(counts, [2, 1]);
            }
        });
    });
}

#[test]
fn registered_kind_remainder_merges_or_enters_inventory_or_drops() {
    for (mode, full) in [(1, false), (2, false), (2, true)] {
        crate::crafting::mod_kinds::tests::with_recipe(mode, |recipes, calls| {
            bare_env(|base| {
                let env = Env {
                    recipes: &recipes,
                    ..*base
                };
                let mut menu = Menu::new(Kind::Crafting);
                if full {
                    for slot in &mut menu.containers[PLAYER] {
                        *slot = Some(ItemStack::new("test:blocked", 64));
                    }
                }
                menu.set_slot(&env, 1, Some(ItemStack::new("test:input", 2)));
                menu.click(&env, 0, 0, Input::Pickup).unwrap();
                assert_eq!(calls.lock().unwrap().len(), 1);
                assert_eq!(menu.slot(1).unwrap().count, if mode == 1 { 2 } else { 1 });
                if mode == 2 && full {
                    assert_eq!(menu.dropped, [ItemStack::new("test:rest", 1)]);
                } else if mode == 2 {
                    assert_eq!(
                        menu.containers[PLAYER]
                            .iter()
                            .flatten()
                            .filter(|s| &*s.item == "test:rest")
                            .map(|s| s.count)
                            .sum::<u32>(),
                        1
                    );
                    assert!(menu.dropped.is_empty());
                }
            });
        });
    }
}

#[test]
fn registered_kind_result_is_cleared_after_grid_change() {
    crate::crafting::mod_kinds::tests::with_recipe(0, |recipes, calls| {
        bare_env(|base| {
            let env = Env {
                recipes: &recipes,
                ..*base
            };
            for kind in [Kind::Crafting, mod_crafting_table()] {
                let mut menu = Menu::new(kind);
                menu.set_slot(&env, 1, Some(ItemStack::new("test:input", 2)));
                assert_eq!(menu.slot(0), Some(&ItemStack::new("test:output", 3)));
                menu.set_slot(&env, 1, Some(ItemStack::new("test:rest", 2)));
                assert!(menu.slot(0).is_none());
                menu.click(&env, 0, 0, Input::Pickup).unwrap();
                assert_eq!(
                    menu.containers[GRID][0],
                    Some(ItemStack::new("test:rest", 2))
                );
                assert!(menu.carried.is_none());
                assert!(calls.lock().unwrap().is_empty());
            }
        });
    });
}

#[test]
fn registered_kind_recomputes_to_no_result_when_reload_removes_last_recipe() {
    crate::crafting::mod_kinds::tests::with_recipe(0, |recipes, calls| {
        bare_env(|base| {
            let old = Env {
                recipes: &recipes,
                ..*base
            };
            for kind in [Kind::Crafting, mod_crafting_table()] {
                let mut menu = Menu::new(kind);
                menu.set_slot(&old, 1, Some(ItemStack::new("test:input", 2)));
                assert_eq!(menu.slot(0), Some(&ItemStack::new("test:output", 3)));
                let root = tempfile::tempdir().unwrap();
                std::fs::create_dir_all(root.path().join("data/minecraft/recipe")).unwrap();
                let reloaded = Recipes::from_sources(
                    root.path(),
                    base.items,
                    &PackOverlay::NONE,
                    Vec::new(),
                    &crate::test_resources::server_load(),
                )
                .unwrap();
                assert!(reloaded.crafting.is_empty());
                let current = Env {
                    recipes: &reloaded,
                    ..*base
                };
                menu.recompute(&current);
                assert!(menu.slot(0).is_none());
                menu.click(&current, 0, 0, Input::Pickup).unwrap();
                assert!(menu.carried.is_none());
                assert_eq!(menu.slot(1), Some(&ItemStack::new("test:input", 2)));
                assert!(calls.lock().unwrap().is_empty());
                assert_eq!(
                    mod_api::__private::parts_installation::crafting_recipe_kinds(),
                    ["test:literal"]
                );
            }
        });
    });
}

/// Menu grids are untrimmed squares, even when the occupied cells form a rectangle.
#[test]
fn registered_kind_pickup_uses_opened_menu_shape_not_occupied_bounds() {
    for shape in [(1, 2), (2, 2), (3, 3)] {
        crate::crafting::mod_kinds::tests::with_shape_recipe(0, Some(shape), |recipes, calls| {
            bare_env(|base| {
                let env = Env {
                    recipes: &recipes,
                    ..*base
                };
                for (kind, size) in [
                    (Kind::Inventory, 2),
                    (Kind::Crafting, 3),
                    (mod_crafting_table(), 3),
                ] {
                    let mut menu = Menu::new(kind);
                    menu.set_slot(&env, 1, Some(ItemStack::new("test:input", 2)));
                    assert_eq!(
                        menu.slot(0),
                        (shape == (size, size))
                            .then(|| ItemStack::new("test:output", 3))
                            .as_ref()
                    );
                    calls.lock().unwrap().clear();
                    menu.click(&env, 0, 0, Input::Pickup).unwrap();
                    if shape == (size, size) {
                        assert_eq!(menu.carried, Some(ItemStack::new("test:output", 3)));
                        assert_eq!(menu.slot(1), Some(&ItemStack::new("test:input", 1)));
                        assert_eq!(calls.lock().unwrap()[0].len(), (size * size) as usize);
                    } else {
                        assert!(menu.carried.is_none());
                        assert_eq!(menu.slot(1), Some(&ItemStack::new("test:input", 2)));
                        assert!(calls.lock().unwrap().is_empty());
                    }
                }
            });
        });
    }
}

/// `ResultSlot.onTake` asks for the remainders once per take, so four soups spend four uses, and a
/// stack that shares the uses sees each of them go. One that does not share them keeps its own.
#[test]
fn shift_click_changes_a_shared_component_once_per_take() {
    use crate::crafting::mod_kinds::tests::{Uses, with_soup_recipe};
    use sunrise_core::nbt::Tag;
    for (shared, left_elsewhere) in [(&[Uses::ID][..], 0), (&[], 4)] {
        mod_api::testing::with_shared_components(shared, || {
            with_soup_recipe(|recipes, left| {
                bare_env(|base| {
                    let env = Env {
                        recipes: &recipes,
                        ..*base
                    };
                    let mut pot = ItemStack::new("test:pot", 1);
                    pot.data_mut().set_other(Uses::ID, Some(Tag::Int(4)));
                    let elsewhere = pot.clone();
                    let uses = |stack: &ItemStack| {
                        let value = stack.data().unwrap().value(Uses::ID);
                        value.map(std::borrow::Cow::into_owned)
                    };
                    let mut menu = Menu::new(Kind::Crafting);
                    menu.set_slot(&env, 1, Some(pot));
                    menu.set_slot(&env, 2, Some(ItemStack::new("test:bowl", 4)));
                    menu.click(&env, 0, 0, Input::QuickMove).unwrap();
                    let soups = menu.containers[PLAYER].iter().flatten();
                    let soups = soups.filter(|s| &*s.item == "test:soup");
                    assert_eq!(soups.map(|s| s.count).sum::<u32>(), 4);
                    assert_eq!(*left.lock().unwrap(), [3, 2, 1, 0]);
                    let pot = menu.slot(1).expect("the pot stays in the grid");
                    assert_eq!(uses(pot), Some(Tag::Int(0)));
                    assert_eq!(uses(&elsewhere), Some(Tag::Int(left_elsewhere)));
                    assert!(menu.slot(2).is_none());
                });
            });
        });
    }
}
