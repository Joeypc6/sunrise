//! Custom NBT data component type registrations (`Hooks::component_types`).

/// A custom NBT data component type registered by a mod in [`crate::Hooks::component_types`].
///
/// Use [`ComponentType::new`] (or `id.into()`) for an ordinary component type, and
/// [`ComponentType::per_stack_instance_identity`] when the component carries a per-stack
/// instance identifier that must not prevent stacking or duplicate across split/clone copies.
/// [`ComponentType::shared_value`] is for a value that copies of a stack share and a mod changes
/// in place.
#[derive(Clone, Debug, PartialEq, Eq, sunrise_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ComponentType {
    /// Explicit `namespace:path` component ID (such as `"mymod:charge"`).
    pub id: String,
    /// Opt-in per-stack instance identity semantics:
    /// - **Stacking:** ignored by stack-merging equality (`ItemStack.isSameItemSameComponents`),
    ///   so a stack carrying this component merges with an otherwise identical stack with or
    ///   without one; damage and ordinary component differences still prevent merging.
    /// - **Copying:** preserved on whole-stack moves, ordinary copies, saves and network round
    ///   trips, and stripped only from the newly created stack on a partial split
    ///   (`ItemStack.split`) or creative middle-click clone (`Slot.safeClone`).
    /// - **Sync:** still compared by container slot listeners, remote slots, equipment change
    ///   sync and hashed-stack verification so an ID assigned without a count change reaches
    ///   the client.
    pub per_stack_instance_identity: bool,
    /// Opt-in shared mutable values, as a Java component value is one object that copies of a
    /// stack refer to:
    /// - **Identity:** setting the component, or reading it from a save or a packet, makes a new
    ///   value; every copy of that stack shares it, including the server's record of what each
    ///   client was last sent. Read it with [`ItemStack::shared`](crate::ItemStack::shared).
    /// - **In-place change:** [`SharedComponent::mutate`](crate::SharedComponent::mutate) changes
    ///   it for all of them at once, and by itself sends no slot update.
    /// - **Equality:** stacks still compare by value, so a newly set value is sent where it
    ///   differs from the last one sent.
    pub shared_value: bool,
}

impl ComponentType {
    /// Create an ordinary custom component type registration for `id`.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            per_stack_instance_identity: false,
            shared_value: false,
        }
    }

    /// Mark this component type as a per-stack instance identity.
    pub fn per_stack_instance_identity(mut self) -> Self {
        self.per_stack_instance_identity = true;
        self
    }

    /// Share this component type's values between copies of a stack.
    pub fn shared_value(mut self) -> Self {
        self.shared_value = true;
        self
    }
}

impl From<String> for ComponentType {
    fn from(id: String) -> Self {
        Self::new(id)
    }
}

impl From<&str> for ComponentType {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}
