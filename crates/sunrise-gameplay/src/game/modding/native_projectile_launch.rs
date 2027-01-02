//! Owner-created rotational throws, distinct from generic entity summoning.
use super::commands::Target;
use mod_api::{Identifier, LivingRef, ProjectileRef};
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_sim::projectiles::{Projectile, ProjectileKind};

impl crate::game::ServerGame<'_> {
    pub fn spawn_projectile_from_rotation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner: LivingRef,
        entity_type: &Identifier,
        stack: &ItemStack,
        offset: f32,
        power: f32,
        inaccuracy: f32,
    ) -> Option<ProjectileRef> {
        if self.entity_ids_exhausted() {
            return None;
        }
        if !self.common.is_logical_server()
            || ![offset, power, inaccuracy].into_iter().all(f32::is_finite)
        {
            return None;
        }
        let target = self.native_living_target(lp, owner)?;
        if self
            .native_target_guest(lp, target)
            .is_some_and(|guest| guest.dimension != lp.common.lv.dim().id())
        {
            return None;
        }
        // A stack whose `projectile_spawned` effects the engine cannot all
        // apply yet (#2670) is refused before anything is made or drawn,
        // rather than spawned without some of them.
        if !self.projectile_spawned_effects_applied(stack) {
            return None;
        }
        let mut carried = stack.clone();
        carried.count = 1;
        let kind = thrown_projectile_kind(&entity_type.to_string(), &carried)?;
        let entity = owner.entity();
        let [x, y, z] = self.entity_eye_position(lp, entity)?;
        let [yaw, pitch] = self.entity_rotation(lp, entity)?;
        let motion = self.native_entity_known_speed(lp, entity)?;
        let on_ground = self.entity_on_ground(lp, entity)?;
        let ((who, uuid, guest), vehicle) =
            self.native_projectile_owner_fields(lp, Some(entity))?;
        // WindChargeItem's factory uses eye height directly; the other
        // supported factories use ThrowableItemProjectile's widened 0.1F offset.
        let start_y = if matches!(&kind, ProjectileKind::WindCharge) {
            y
        } else {
            y - f64::from(0.1_f32)
        };
        let mut shot = Projectile::new(kind, Vec3::new(x, start_y, z), who);
        (shot.owner_ref, shot.guest, shot.owner_vehicle) = (uuid, guest, vehicle);
        let mut velocity = Vec3::ZERO;
        let mut own = sunrise_sim::save::Constructed::fresh();
        shot.shoot_from_rotation(
            &mut velocity,
            &mut own.random,
            pitch,
            yaw,
            offset,
            power,
            inaccuracy,
            motion,
            on_ground,
        );
        if shot.kind.is_throwable_item() {
            shot.set_thrown_item(Some(carried.clone()));
        }
        shot.item = Some(carried);
        let id = self.spawn_owned_projectile(lp, Some(target), shot, velocity, own, stack)?;
        self.projectile(lp, self.entity(lp, id)?)
    }

    pub fn spawn_projectile_using_shoot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity_type: &Identifier,
        stack: &ItemStack,
        position: [f64; 3],
        direction: [f64; 3],
        power: f32,
        inaccuracy: f32,
    ) -> Option<ProjectileRef> {
        if self.entity_ids_exhausted() {
            return None;
        }
        if !self.common.is_logical_server()
            || !position.into_iter().all(f64::is_finite)
            || !direction.into_iter().all(f64::is_finite)
            || ![power, inaccuracy].into_iter().all(f32::is_finite)
        {
            return None;
        }
        if !self.projectile_spawned_effects_applied(stack) {
            return None;
        }
        let mut carried = stack.clone();
        carried.count = 1;
        let kind = thrown_projectile_kind(&entity_type.to_string(), &carried)?;
        let mut shot =
            Projectile::new(kind, Vec3::new(position[0], position[1], position[2]), None);
        if shot.kind.is_throwable_item() {
            shot.set_thrown_item(Some(carried.clone()));
        }
        shot.item = Some(carried);
        let id = self.shoot_fresh_projectile(lp, shot, direction, power, inaccuracy, stack)?;
        self.projectile(lp, self.entity(lp, id)?)
    }

    /// `Projectile.spawnProjectileUsingShoot`: roll spread from the projectile's own random and spawn it.
    pub(in crate::game::server_side) fn shoot_fresh_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut shot: Projectile,
        direction: [f64; 3],
        power: f32,
        inaccuracy: f32,
        stack: &ItemStack,
    ) -> Option<u32> {
        let (velocity, own) = roll_fresh_projectile_shot(&mut shot, direction, power, inaccuracy);
        self.spawn_projectile(lp, shot, velocity, own, stack)
    }

    /// `Projectile.spawnProjectile` for a shot whose owner is `owner`. A player
    /// owner may be an inactive guest; resolve that body before inserting the shot
    /// so join listeners see its real owner in the right level.
    pub(in crate::game::server_side) fn spawn_owned_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner: Option<Target>,
        shot: Projectile,
        velocity: Vec3,
        own: sunrise_sim::save::Constructed,
        stack: &ItemStack,
    ) -> Option<u32> {
        match owner {
            Some(t @ (Target::Player | Target::Guest(_))) => {
                self.for_player(lp, t, |game, lp| {
                    game.spawn_projectile(lp, shot, velocity, own, stack)
                })?
            }
            _ => self.spawn_projectile(lp, shot, velocity, own, stack),
        }
    }
}

/// Construct a fresh projectile RNG + UUID and roll `Projectile.shoot` spread from it.
pub(in crate::game::server_side) fn roll_fresh_projectile_shot(
    shot: &mut Projectile,
    direction: [f64; 3],
    power: f32,
    inaccuracy: f32,
) -> (Vec3, sunrise_sim::save::Constructed) {
    let mut own = sunrise_sim::save::Constructed::fresh();
    let mut velocity = Vec3::ZERO;
    shot.shoot(&mut velocity, &mut own.random, direction, power, inaccuracy);
    (velocity, own)
}

/// The thrown item projectile `entity_type` names, carrying `carried`:
/// vanilla's throwables or a content thrown type. None for any other type.
pub(in crate::game::server_side) fn thrown_projectile_kind(
    entity_type: &str,
    carried: &ItemStack,
) -> Option<ProjectileKind> {
    Some(match entity_type {
        "minecraft:snowball" => ProjectileKind::Snowball,
        "minecraft:egg" => ProjectileKind::Egg,
        "minecraft:ender_pearl" => ProjectileKind::EnderPearl,
        "minecraft:experience_bottle" => ProjectileKind::ExperienceBottle,
        "minecraft:wind_charge" => ProjectileKind::WindCharge,
        "minecraft:splash_potion" => ProjectileKind::Potion(Box::new(carried.clone()), false),
        "minecraft:lingering_potion" => ProjectileKind::Potion(Box::new(carried.clone()), true),
        id => ProjectileKind::Thrown(sunrise_sim::projectiles::thrown_type(id)?),
    })
}

use sunrise_gameplay_common::game::native_entity_motion_values::NativeEntityMotionValuesGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
