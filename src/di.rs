//! An implementation of [dependency injection].
//!
//! Stores at most one value per concrete TypeId. Functions declare dependencies
//! through their argument types; dispatch clones those values into arguments.
//! Use [`crate::type_check`] before dispatch to validate declared dependencies.
//! Custom handlers and custom Injectable implementations must honor their
//! contracts.
//!
//! [dependency injection]: https://en.wikipedia.org/wiki/Dependency_injection

use crate::send::{BoxFuture, MaybeSend, MaybeSync};

use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, BTreeSet},
    fmt::{Debug, Formatter, Write},
    future::{Future, ready},
    panic::Location,
    sync::Arc,
};

use crate::Type;

#[cfg(feature = "tagged-dependencies")]
mod tagged;
#[cfg(feature = "tagged-dependencies")]
pub use tagged::Tagged;

/// A DI container keyed by concrete Rust types.
///
/// Clones share stored values and a copy-on-write binding table. Mutating a
/// clone cannot alter the bindings of another clone. Reference counts and
/// allocation strategy are implementation details.
///
/// ## Equality is key-only (#5)
///
/// `PartialEq` compares only the set of stored types (`TypeId` keys), never
/// the values: stored values are `Arc<dyn Any + Send + Sync>`, which cannot
/// be compared in general. Consequently `deps![1i32] == deps![2i32]` and
/// `deps!["a"] == deps!["b"]` are both `true`. Never use `==` on two
/// containers as a value assertion — compare the values explicitly with
/// [`DependencyMap::get`] or [`DependencyMap::try_get`] instead.
///
/// Missing dependencies are detected at runtime. Use [`crate::type_check`] to
/// validate declared requirements before dispatch.
///
/// # Examples
///
/// ```
/// use dptree::di::DependencyMap;
/// use std::sync::Arc;
///
/// let mut container = DependencyMap::new();
/// container.insert(5_i32);
/// container.insert("abc");
///
/// assert_eq!(container.get(), Arc::new(5_i32));
/// assert_eq!(container.get(), Arc::new("abc"));
///
/// // If a type of a value already exists within the container, it will be replaced.
/// let old_value = container.insert(10_i32).unwrap();
///
/// assert_eq!(old_value, Arc::new(5_i32));
/// assert_eq!(container.get(), Arc::new(10_i32));
/// ```
///
/// When a value is not found within the container, it will panic:
///
/// ```should_panic
/// use dptree::di::DependencyMap;
/// use std::sync::Arc;
///
/// let mut container = DependencyMap::new();
/// container.insert(10i32);
/// container.insert(true);
/// container.insert("static str");
///
/// // `alloc::string::String` was requested, but not provided. Available types:
/// //     `i32`
/// //     `&str`
/// //     `bool`
/// let string: Arc<String> = container.get();
/// ```
#[derive(Default, Clone)]
pub struct DependencyMap {
    map: Option<Arc<BTreeMap<TypeId, Dependency>>>,
}

impl Debug for DependencyMap {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DependencyMap").field("map", self.bindings()).finish()
    }
}

#[derive(Clone)]
pub(crate) struct Dependency {
    pub(crate) type_name: &'static str,
    inner: Arc<dyn Any + Send + Sync>,
}

impl Dependency {
    fn into_value<T: Send + Sync + 'static>(self) -> Arc<T> {
        self.inner.downcast().expect("Values are stored by `TypeId`")
    }
}

impl Debug for Dependency {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dependency").field("type_name", &self.type_name).finish_non_exhaustive()
    }
}

// Key-only equality by design (#5): values are `dyn Any` and cannot be
// compared generally. See the `DependencyMap` documentation; compare values
// with `get`/`try_get` when they matter.
impl PartialEq for DependencyMap {
    fn eq(&self, other: &Self) -> bool {
        let keys1 = self.bindings().keys();
        let keys2 = other.bindings().keys();
        keys1.len() == keys2.len() && keys1.zip(keys2).all(|(k1, k2)| k1 == k2)
    }
}

impl DependencyMap {
    pub(crate) fn bindings(&self) -> &BTreeMap<TypeId, Dependency> {
        static EMPTY: BTreeMap<TypeId, Dependency> = BTreeMap::new();
        self.map.as_deref().unwrap_or(&EMPTY)
    }

    fn bindings_mut(&mut self) -> &mut BTreeMap<TypeId, Dependency> {
        Arc::make_mut(self.map.get_or_insert_with(|| Arc::new(BTreeMap::new())))
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a value into the container.
    ///
    /// Returns the previous value, or None if the type was not bound.
    pub fn insert<T: Send + Sync + 'static>(&mut self, item: T) -> Option<Arc<T>> {
        self.bindings_mut()
            .insert(
                TypeId::of::<T>(),
                Dependency { type_name: std::any::type_name::<T>(), inner: Arc::new(item) },
            )
            .map(Dependency::into_value::<T>)
    }

    /// Moves all bindings from another container into this one, replacing any
    /// existing bindings with the same TypeId (#8).
    ///
    /// Unlike [`DependencyMap::insert`], replaced bindings are not returned:
    /// merging `deps![2i32]` into `deps![1i32]` leaves `2` bound in this
    /// container (other snapshots may still reference the old value).
    pub fn insert_container(&mut self, container: Self) {
        match (&mut self.map, container.map) {
            (_, None) => {}
            (slot @ None, Some(other)) => *slot = Some(other),
            (Some(current), Some(other)) if Arc::ptr_eq(current, &other) => {}
            (Some(current), Some(other)) => {
                let current = Arc::make_mut(current);
                match Arc::try_unwrap(other) {
                    Ok(owned) => current.extend(owned),
                    Err(shared) => {
                        current.extend(shared.iter().map(|(id, dep)| (*id, dep.clone())))
                    }
                }
            }
        }
    }

    /// Removes a value from the container.
    ///
    /// Returns the removed value, or None if the type is absent.
    pub fn remove<T: Send + Sync + 'static>(&mut self) -> Option<Arc<T>> {
        let key = TypeId::of::<T>();
        let map = self.map.as_mut()?;
        // A missing removal must not copy a shared binding table.
        if !map.contains_key(&key) {
            return None;
        }
        let removed = Arc::make_mut(map).remove(&key);
        if map.is_empty() {
            self.map = None;
        }
        removed.map(Dependency::into_value::<T>)
    }

    /// Retrieves the value of type `V` from this container.
    ///
    /// ## Panics
    ///
    /// If the container has no value of type `V`.
    pub fn get<V>(&self) -> Arc<V>
    where
        V: Send + Sync + 'static,
    {
        self.try_get().unwrap_or_else(|| self.missing_dependency::<V>())
    }

    /// Tries to get a value from the container; does not panic.
    pub fn try_get<V: Send + Sync + 'static>(&self) -> Option<Arc<V>> {
        self.bindings().get(&TypeId::of::<V>()).cloned().map(Dependency::into_value::<V>)
    }

    // Built-in injection needs an owned clone of V, not an owned Arc<V>.
    fn get_ref<V: Send + Sync + 'static>(&self) -> &V {
        let dep = self
            .bindings()
            .get(&TypeId::of::<V>())
            .unwrap_or_else(|| self.missing_dependency::<V>());
        dep.inner.downcast_ref().expect("Values are stored by `TypeId`")
    }

    #[cold]
    fn missing_dependency<V: 'static>(&self) -> ! {
        panic!(
            "`{}` was requested, but not provided. Available types:\n{}",
            std::any::type_name::<V>(),
            self.available_types_with_collision_hint::<V>()
        )
    }

    fn available_types_with_collision_hint<V: 'static>(&self) -> String {
        let mut list = self.available_types();
        let name = std::any::type_name::<V>();
        let id = TypeId::of::<V>();
        for (provided_id, dep) in self.bindings() {
            if dep.type_name == name && *provided_id != id {
                writeln!(
                    list,
                    "    Same type name, different TypeId: requested {id:?}, provided \
                     {provided_id:?}. Check duplicate crate identities or distinct types with the \
                     same name."
                )
                .unwrap();
            }
        }
        list
    }

    fn available_types(&self) -> String {
        let mut list = String::new();

        for dep in self.bindings().values() {
            writeln!(list, "    `{}`", dep.type_name).unwrap();
        }

        list
    }
}

/// Binds declared dependencies to a callable.
///
/// Built-in implementations cover async functions with 0–12 arguments and
/// synchronous functions wrapped in [`Asyncify`]. Custom implementations must
/// report every type they require.
pub trait Injectable<Output, FnArgs>
where
    Output: 'static,
{
    fn inject<'a>(&'a self, container: &'a DependencyMap) -> CompiledFn<'a, Output>;

    /// Invokes this function once using the supplied dependencies.
    ///
    /// The default preserves the existing custom injector contract, keeping
    /// its bound callable alive until the returned future completes or is
    /// dropped. Built-in injectors bypass the intermediate callable.
    fn invoke<'a>(&'a self, container: &'a DependencyMap) -> BoxFuture<'a, Output> {
        let bound = self.inject(container);
        Box::pin(async move { bound().await })
    }

    /// Returns the declared input types for runtime validation.
    fn input_types() -> BTreeSet<Type>;

    /// Returns the map of obligations of this function.
    ///
    /// The map contains all types from [`Self::input_types`] as keys, each one
    /// corresponding to the current [`Location::caller`].
    ///
    /// [`Location::caller`]: std::panic::Location::caller
    #[track_caller]
    fn obligations() -> BTreeMap<Type, &'static Location<'static>> {
        let location = Location::caller();
        Self::input_types().into_iter().map(|ty| (ty, location)).collect()
    }
}

/// A callable bound to a dependency container. For built-in injection,
/// argument lookup and cloning happen on each invocation, not when binding.
#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
pub type CompiledFn<'a, Output> = Arc<dyn Fn() -> BoxFuture<'a, Output> + Send + Sync + 'a>;
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
pub type CompiledFn<'a, Output> = Arc<dyn Fn() -> BoxFuture<'a, Output> + 'a>;

/// Turns a synchronous function into a type that implements [`Injectable`].
pub struct Asyncify<F>(pub F);

macro_rules! impl_into_di {
    ($($generic:ident),*) => {
        impl<Func, Output, Fut, $($generic),*> Injectable<Output, ($($generic,)*)> for Func
        where
            Func: Fn($($generic),*) -> Fut + MaybeSend + MaybeSync + 'static,
            Fut: Future<Output = Output> + MaybeSend + 'static,
            Output: 'static,
            $($generic: Clone + Send + Sync + 'static),*
        {
            #[allow(non_snake_case)]
            #[allow(unused_variables)]
            fn inject<'a>(&'a self, container: &'a DependencyMap) -> CompiledFn<'a, Output> {
                Arc::new(move || self.invoke(container))
            }

            #[allow(non_snake_case)]
            #[allow(unused_variables)]
            fn invoke<'a>(&'a self, container: &'a DependencyMap) -> BoxFuture<'a, Output> {
                $(let $generic = container.get_ref::<$generic>().clone();)*
                Box::pin(self($($generic),*))
            }

            fn input_types() -> BTreeSet<Type> {
                BTreeSet::from([
                    $(Type::of::<$generic>()),*
                ])
            }
        }

        impl<Func, Output, $($generic),*> Injectable<Output, ($($generic,)*)> for Asyncify<Func>
        where
            Func: Fn($($generic),*) -> Output + MaybeSend + MaybeSync + 'static,
            Output: MaybeSend + 'static,
            $($generic: Clone + Send + Sync + 'static),*
        {
            #[allow(non_snake_case)]
            #[allow(unused_variables)]
            fn inject<'a>(&'a self, container: &'a DependencyMap) -> CompiledFn<'a, Output> {
                Arc::new(move || self.invoke(container))
            }

            #[allow(non_snake_case)]
            #[allow(unused_variables)]
            fn invoke<'a>(&'a self, container: &'a DependencyMap) -> BoxFuture<'a, Output> {
                let Asyncify(this) = self;
                $(let $generic = container.get_ref::<$generic>().clone();)*
                Box::pin(ready(this($($generic),*)))
            }

            fn input_types() -> BTreeSet<Type> {
                BTreeSet::from([
                    $(Type::of::<$generic>()),*
                ])
            }
        }
    };
}

impl_into_di!();
impl_into_di!(T1);
impl_into_di!(T1, T2);
impl_into_di!(T1, T2, T3);
impl_into_di!(T1, T2, T3, T4);
impl_into_di!(T1, T2, T3, T4, T5);
impl_into_di!(T1, T2, T3, T4, T5, T6);
impl_into_di!(T1, T2, T3, T4, T5, T6, T7);
impl_into_di!(T1, T2, T3, T4, T5, T6, T7, T8);
impl_into_di!(T1, T2, T3, T4, T5, T6, T7, T8, T9);
impl_into_di!(T1, T2, T3, T4, T5, T6, T7, T8, T9, T10);
impl_into_di!(T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11);
impl_into_di!(T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12);

/// Constructs [`DependencyMap`] with a list of dependencies.
///
/// # Examples
///
/// ```
/// use dptree::di::DependencyMap;
///
/// let map = dptree::deps![123, "abc", true];
///
/// let i: i32 = *map.get();
/// let str: &str = *map.get();
/// let b: bool = *map.get();
///
/// assert!(i == 123);
/// assert!(str == "abc");
/// assert!(b == true);
/// ```
#[macro_export]
macro_rules! deps {
    ($($dep:expr),* $(,)?) => {
        {
            // In the case if this macro receives zero arguments.
            #[allow(unused_mut)]
            let mut map = $crate::di::DependencyMap::new();
            $(map.insert($dep);)*
            map
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    crate::cross_test! {
        fn get() {
            let mut map = DependencyMap::new();
            map.insert(42i32);
            map.insert("hello world");
            map.insert_container(deps![true]);

            assert_eq!(map.get(), Arc::new(42i32));
            assert_eq!(map.get(), Arc::new("hello world"));
            assert_eq!(map.get(), Arc::new(true));
        }

        fn try_get() {
            let mut map = DependencyMap::new();
            assert_eq!(map.try_get::<i32>(), None);
            map.insert(42i32);
            assert_eq!(map.try_get(), Some(Arc::new(42i32)));
            assert_eq!(map.try_get::<f32>(), None);
        }

        fn same_keys() {
            // #5: equality is key-only by design. Different values of the
            // same types compare equal; values must be checked via `get`.
            assert_eq!(deps![1i32], deps![2i32]);
            assert_eq!(deps!["a"], deps!["b"]);
            assert_eq!(*deps![2i32].get::<i32>(), 2);

            let mut map_bool1 = DependencyMap::new();
            let mut map_bool2 = DependencyMap::new();
            let map_empty = DependencyMap::new();

            map_bool1.insert(false);
            map_bool2.insert(true);

            assert_eq!(map_bool1, map_bool2);
            assert_ne!(map_bool1, map_empty);
            assert_ne!(map_bool2, map_empty);
            assert_ne!(deps![1i32], deps![1i64]);
        }

        fn insert_container_overwrites_same_type() {
            // #8: merging replaces the existing binding; the old value is
            // dropped (contrast `insert`, which returns it).
            let mut map = deps![1i32];
            let old = map.insert(2i32).unwrap();
            assert_eq!(*old, 1);
            map.insert_container(deps![3i32]);
            assert_eq!(*map.get::<i32>(), 3);
        }
    }
}
