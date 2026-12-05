// lint: expect(foreign_reexport)
pub use derive_refineable::Refineable;

/// `#[derive(Refineable)]` generates `<Name>Refinement`: `#[refineable]` fields become their
/// refinement type, `Option<T>` stays, other fields become `Option<T>`.
pub trait Refineable: Clone {
    type Refinement: Refineable<Refinement = Self::Refinement> + IsEmpty + Default;

    /// Only non-empty values apply; refineable fields refine recursively, others are replaced.
    fn refine(&mut self, refinement: &Self::Refinement);

    /// Returns a new instance with the refinement applied, equivalent to cloning `self` and calling
    /// `refine` on it.
    fn refined(self, refinement: Self::Refinement) -> Self;

    /// Whether this instance already contains every `Some` value of the refinement.
    fn is_superset_of(&self, refinement: &Self::Refinement) -> bool;

    /// Fields equal to the refinement's become `None`; refineable fields subtract recursively.
    fn subtract(&self, refinement: &Self::Refinement) -> Self::Refinement;
}

pub trait IsEmpty {
    /// Returns `true` if applying this refinement would have no effect.
    fn is_empty(&self) -> bool;
}
