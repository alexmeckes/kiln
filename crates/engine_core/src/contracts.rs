//! Opt-in generated component contracts and read-only gameplay invariants.
use crate::{Component, EngineBuilder, Mutable};
pub use engine_model::contracts::*;

impl EngineBuilder {
    /// Register the same field schema and validator in the model and runtime.
    pub fn register_contract<T>(&mut self) -> Result<&mut Self, String>
    where
        T: ComponentContract + Component<Mutability = Mutable> + Clone,
    {
        self.register_component::<T>(T::KIND, T::descriptor(), T::validate)
    }

    /// Check every matching row in UUID order during complete-world validation.
    /// Unlike a scenario expectation, a failure here quarantines the runtime.
    pub fn add_invariant<I: Invariant>(&mut self) -> Result<&mut Self, String> {
        if !self
            .registry
            .component_names_by_type
            .contains_key(&std::any::TypeId::of::<I::Subject>())
        {
            return Err(format!("Unregistered component for invariant {}", I::NAME));
        }
        self.add_named_restore_validator(I::NAME, |world| {
            for (id, value) in world.iter::<I::Subject>() {
                I::check(id, value)
                    .map_err(|reason| format!("Invariant {} failed on {id}: {reason}", I::NAME))?;
            }
            Ok(())
        })
    }
}

pub trait Invariant {
    const NAME: &'static str;
    type Subject: Component;
    fn check(id: &str, value: &Self::Subject) -> Result<(), String>;
}

/// Generate an ordinary component, strict serde codec, component descriptor
/// and optional cross-field validator. Game crates use their existing
/// `serde`, `serde_json` and `bevy_ecs` dependencies.
#[macro_export]
macro_rules! component_contract {
    (
        $vis:vis struct $name:ident { $($field_vis:vis $field:ident: $ty:ty),+ $(,)? }
        kind: $kind:expr,
        $(requires: [$($required:expr),* $(,)?],)?
        $(validate: $validate:expr,)?
    ) => {
        #[derive($crate::Component, Clone, Debug, ::serde::Serialize, ::serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        $vis struct $name { $($field_vis $field: $ty),+ }

        impl $crate::contracts::ComponentContract for $name {
            const KIND: &'static str = $kind;
            fn descriptor() -> ::serde_json::Value {
                ::serde_json::json!({
                    $("requires": [$($required),*],)?
                    "fields": { $((stringify!($field)): <$ty as $crate::contracts::FieldContract>::field()),+ }
                })
            }
            $(fn validate(&self) -> Result<(), String> {
                let validate: fn(&$name) -> Result<(), String> = $validate;
                validate(self)
            })?
        }
    };
}
