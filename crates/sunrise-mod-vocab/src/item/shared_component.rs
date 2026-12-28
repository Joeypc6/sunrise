//! Component values shared by every copy of a stack (`ComponentType::shared_value`).
use crate::{Component, ComponentId, CraftingRemainders, ServerHost, StackError};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use sunrise_core::nbt::Tag;

/// The value of a component registered with
/// [`ComponentType::shared_value`](crate::ComponentType::shared_value), as every copy of the
/// stack it was set on holds it.
///
/// Get one with [`ItemStack::shared`](crate::ItemStack::shared) or
/// [`ItemStackView::shared`](crate::ItemStackView::shared). Cloning the handle, or the stack,
/// refers to the same value; setting the component makes a new one, and
/// [`ItemStack::set_shared`](crate::ItemStack::set_shared) puts this one on another stack.
/// Comparing handles with `==` compares component and value, as stacks do; [`Self::is_same`]
/// compares identities.
///
/// The identity lasts as long as a stack or handle in this process holds it. A stack read back
/// from a save or a packet starts a new one, holding the value that was saved or sent. So does a
/// stack rebuilt from its data: one inside another stack's component, or lent by a loot query.
/// A placed block's saved data keeps no identity either: a block entity type takes the handle with
/// [`ImplicitComponentInput::shared`](crate::ImplicitComponentInput::shared) and returns it with
/// [`ImplicitComponentOutput::set_shared`](crate::ImplicitComponentOutput::set_shared).
///
/// ```compile_fail,E0277
/// fn requires_wire<T: mod_api::wire::Wire>() {}
/// requires_wire::<mod_api::SharedComponent>();
/// ```
// no wire: a process-local identity; stacks carry its value across Wire boundaries.
#[derive(Clone, Debug)]
#[non_exhaustive]
// A trait object: clippy's mutable_key_type would refuse mods' ItemResource keys, whose hash skips it.
pub struct SharedComponent(Arc<dyn Shared>);

trait Shared: std::fmt::Debug + Send + Sync {
    fn shared(&self) -> &SharedValue;
}

impl Shared for SharedValue {
    fn shared(&self) -> &SharedValue {
        self
    }
}

#[derive(Debug)]
struct SharedValue {
    id: ComponentId,
    value: RwLock<Tag>,
}

impl SharedComponent {
    fn new(id: ComponentId, value: Tag) -> Self {
        Self(Arc::new(SharedValue {
            id,
            value: RwLock::new(value),
        }))
    }

    /// The component's id.
    pub fn id(&self) -> &ComponentId {
        &self.0.shared().id
    }

    /// The value now, as NBT.
    pub fn value(&self) -> Tag {
        self.0
            .shared()
            .value
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The value now, through its descriptor. None for another component's descriptor or a value
    /// it does not decode.
    pub fn get<C: Component>(&self, component: &C) -> Option<C::Value> {
        if component.id() != self.id().as_str() {
            return None;
        }
        component.decode(&self.value())
    }

    /// Whether both handles refer to one value, so that a [`Self::mutate`] through either shows
    /// in both. Two values that are only equal are not the same.
    pub fn is_same(&self, other: &Self) -> bool {
        std::ptr::eq(self.0.shared(), other.0.shared())
    }

    /// Change the value in place, for every stack that shares it: copies in other slots, and the
    /// server's record of what each client was last sent. Those records still compare equal to
    /// the slots, so the change alone sends no slot update. A client sees it with that slot's
    /// next update for another reason, or after the component is set anew.
    ///
    /// This is not a slot write: it fires no slot or inventory notice, marks nothing for saving,
    /// and an aborted transaction does not undo it. Another component's descriptor, or one that
    /// does not decode the value, is refused with [`StackError::InvalidComponent`] and changes
    /// nothing.
    pub fn mutate<C: Component>(
        &self,
        _host: &mut dyn ServerHost,
        component: &C,
        edit: impl FnOnce(&mut C::Value),
    ) -> Result<(), StackError> {
        self.edit(component, edit)
    }

    /// [`Self::mutate`] from
    /// [`CraftingRecipeKind::remaining_items`](crate::CraftingRecipeKind::remaining_items),
    /// which has no server host: `context` is the view that callback is given. The server asks it
    /// once per take, so a shift-click's later takes each see the change of the one before.
    pub fn mutate_in_craft<C: Component>(
        &self,
        _context: &dyn CraftingRemainders,
        component: &C,
        edit: impl FnOnce(&mut C::Value),
    ) -> Result<(), StackError> {
        self.edit(component, edit)
    }

    fn edit<C: Component>(
        &self,
        component: &C,
        edit: impl FnOnce(&mut C::Value),
    ) -> Result<(), StackError> {
        let mut value = self
            .get(component)
            .ok_or_else(|| StackError::InvalidComponent {
                id: self.id().clone(),
            })?;
        edit(&mut value);
        let value = component.encode(value);
        *self
            .0
            .shared()
            .value
            .write()
            .unwrap_or_else(PoisonError::into_inner) = value;
        Ok(())
    }
}

impl PartialEq for SharedComponent {
    fn eq(&self, other: &Self) -> bool {
        self.is_same(other) || (self.id() == other.id() && self.value() == other.value())
    }
}
impl Eq for SharedComponent {}

/// The shared values one stack holds, in id order. Empty, and unallocated, without any.
// exhaustive: private storage of the API and engine stacks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SharedComponents(Vec<SharedComponent>);

impl SharedComponents {
    /// No shared values.
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Whether the stack holds none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The value of component `id`.
    pub fn get(&self, id: &str) -> Option<&SharedComponent> {
        Some(&self.0[self.find(id).ok()?])
    }

    /// Every value, in id order.
    pub fn iter(&self) -> std::slice::Iter<'_, SharedComponent> {
        self.0.iter()
    }

    /// Hold `shared`, in place of any value of its component.
    pub fn insert(&mut self, shared: SharedComponent) {
        match self.find(shared.id().as_str()) {
            Ok(at) => self.0[at] = shared,
            Err(at) => self.0.insert(at, shared),
        }
    }

    /// Drop and return the value of component `id`.
    pub fn remove(&mut self, id: &str) -> Option<SharedComponent> {
        let at = self.find(id).ok()?;
        Some(self.0.remove(at))
    }

    /// Drop the values of the components `keep` refuses; whether any went.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|shared| keep(shared.id().as_str()));
        self.0.len() != before
    }

    /// Hold `other`'s value of each component both have.
    pub fn adopt(&mut self, other: &Self) {
        for shared in &mut self.0 {
            if let Some(adopted) = other.get(shared.id().as_str()) {
                *shared = adopted.clone();
            }
        }
    }

    /// Give each value a new identity, so that no later change reaches these.
    pub fn detach(&mut self) {
        for shared in &mut self.0 {
            *shared = SharedComponent::new(shared.id().clone(), shared.value());
        }
    }

    /// Whether both hold the same identities.
    pub fn is_same(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.iter().zip(other.iter()).all(|(a, b)| a.is_same(b))
    }

    fn find(&self, id: &str) -> Result<usize, usize> {
        self.0
            .binary_search_by(|shared| shared.id().as_str().cmp(id))
    }
}

static SHARED_COMPONENTS: OnceLock<Vec<ComponentId>> = OnceLock::new();

std::thread_local! {
    #[cfg(any(test, feature = "testing"))]
    static TEST_SHARED: std::cell::RefCell<Option<Vec<ComponentId>>> =
        const { std::cell::RefCell::new(None) };
}

fn sorted(ids: impl IntoIterator<Item = ComponentId>) -> Vec<ComponentId> {
    let mut ids: Vec<_> = ids.into_iter().collect();
    ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    ids
}

/// Freeze the components registered with `shared_value`.
pub(crate) fn install_shared_components(ids: Vec<ComponentId>) {
    if !ids.is_empty() {
        let _ = SHARED_COMPONENTS.set(sorted(ids));
    }
}

fn with_registered<R>(read: impl FnOnce(&[ComponentId]) -> R) -> R {
    #[cfg(any(test, feature = "testing"))]
    if let Some(ids) = TEST_SHARED.with_borrow(Clone::clone) {
        return read(&ids);
    }
    read(SHARED_COMPONENTS.get().map_or(&[], Vec::as_slice))
}

/// Whether any component is registered with `shared_value`.
pub fn has_shared_components() -> bool {
    with_registered(|ids| !ids.is_empty())
}

/// Whether component `id` is registered with `shared_value`.
pub fn is_shared_component(id: &str) -> bool {
    with_registered(|ids| find_id(ids, id).is_some())
}

/// A new shared value where component `id` is registered with `shared_value`.
pub fn new_shared_component(id: &str, value: &Tag) -> Option<SharedComponent> {
    with_registered(|ids| {
        let id = find_id(ids, id)?;
        Some(SharedComponent::new(id.clone(), value.clone()))
    })
}

fn find_id<'a>(ids: &'a [ComponentId], id: &str) -> Option<&'a ComponentId> {
    let at = ids.binary_search_by(|known| known.as_str().cmp(id)).ok()?;
    Some(&ids[at])
}

/// Run `f` with `ids` as this thread's components registered with `shared_value`.
#[cfg(any(test, feature = "testing"))]
pub fn with_shared_components<R>(ids: &[&str], f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Vec<ComponentId>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_SHARED.set(self.0.take());
        }
    }
    let ids = sorted(
        ids.iter()
            .map(|id| ComponentId::new(id).expect("a component id")),
    );
    let _restore = Restore(TEST_SHARED.replace(Some(ids)));
    f()
}

#[cfg(test)]
#[path = "shared_component_tests.rs"]
mod tests;
