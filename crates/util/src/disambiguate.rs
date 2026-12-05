use std::collections::HashMap;
use std::hash::Hash;

/// Colliding items step up their detail level until unique or until `get_description` reaches
/// a fixed point, where the item stops being checked, so identical items can't loop forever.
pub fn compute_disambiguation_details<T, D>(items: &[T], get_description: impl Fn(&T, usize) -> D) -> Vec<usize>
where
    D: Eq + Hash + Clone,
{
    let mut details = vec![0_usize; items.len()];
    let mut descriptions: HashMap<D, Vec<usize>> = HashMap::default();
    let mut current_descriptions: Vec<D> = items.iter().map(|item| get_description(item, 0)).collect();

    loop {
        let mut any_collisions = false;

        for (index, (item, &detail)) in items.iter().zip(&details).enumerate() {
            if detail > 0 {
                let new_description = get_description(item, detail);
                if new_description == current_descriptions[index] {
                    continue;
                }
                current_descriptions[index] = new_description;
            }
            descriptions.entry(current_descriptions[index].clone()).or_default().push(index);
        }

        for (_, indices) in descriptions.drain() {
            if indices.len() > 1 {
                any_collisions = true;
                for index in indices {
                    details[index] += 1;
                }
            }
        }

        if !any_collisions {
            break;
        }
    }

    details
}
