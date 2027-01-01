//! Searchable node palette entries built from the shared registry.

use just_flow_core::{NodeCategory, NodeTypeDescriptor, NodeTypeRegistry};

fn category_rank(category: NodeCategory) -> u8 {
    match category {
        NodeCategory::Agent => 0,
        NodeCategory::Loader => 1,
        NodeCategory::Relay => 2,
        NodeCategory::Dispatch => 3,
        NodeCategory::Merge => 4,
        NodeCategory::Judge => 5,
        NodeCategory::Plugin => 6,
    }
}

/// Return built-in and registered plugin type descriptors, grouped by category order
/// and filtered case-insensitively by display name, type id, category, or description.
pub fn palette_entries(registry: &NodeTypeRegistry, query: &str) -> Vec<NodeTypeDescriptor> {
    let query = query.trim().to_lowercase();
    let mut entries: Vec<NodeTypeDescriptor> = registry
        .list()
        .into_iter()
        .filter(|descriptor| {
            if query.is_empty() {
                return true;
            }
            descriptor.name.to_lowercase().contains(&query)
                || descriptor.type_id.as_str().to_lowercase().contains(&query)
                || descriptor.description.to_lowercase().contains(&query)
                || descriptor.category.label_zh().contains(&query)
        })
        .cloned()
        .collect();
    entries.sort_by(|a, b| {
        category_rank(a.category)
            .cmp(&category_rank(b.category))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.type_id.as_str().cmp(b.type_id.as_str()))
    });
    entries
}
