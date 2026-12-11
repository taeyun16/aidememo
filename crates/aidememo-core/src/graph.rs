//! Graph traversal operations for AideMemo.
//!
//! Provides BFS/DFS traversal, path finding, and graph health checks.

use crate::error::Result;
use crate::sqlite_store::SqliteStore;
use crate::types::*;

/// Graph traversal engine.
pub struct Graph<'a> {
    store: &'a SqliteStore,
}

impl<'a> Graph<'a> {
    /// Create a new graph traversal engine.
    pub fn new(store: &'a SqliteStore) -> Self {
        Self { store }
    }

    /// Traverse the graph from a starting entity.
    ///
    /// Uses BFS to find all reachable entities within the given depth.
    pub fn traverse(&self, start_name: &str, opts: TraverseOpts) -> Result<TraverseResult> {
        self.traverse_scoped(start_name, opts, None)
    }

    /// Traverse the graph while restricting entities and relations to
    /// `source_id`. Scoped edges must be explicitly owned by that namespace;
    /// legacy unscoped edges are hidden.
    pub fn traverse_scoped(
        &self,
        start_name: &str,
        opts: TraverseOpts,
        source_id: Option<&str>,
    ) -> Result<TraverseResult> {
        let start_id = self.store.entity_get_scoped(start_name, source_id)?.id;
        let max_depth = opts.depth;
        let direction = opts.direction;
        let relation_types: Option<Vec<String>> = opts
            .relation_types
            .map(|v| v.into_iter().map(|rt| rt.0).collect());

        let mut visited: std::collections::HashSet<EntityId> = std::collections::HashSet::new();
        let mut entities: Vec<EntitySummary> = Vec::new();
        let mut relations: Vec<RelationRecord> = Vec::new();

        // BFS queue: (entity_id, depth)
        let mut queue: Vec<(EntityId, u32)> = vec![(start_id, 0)];
        visited.insert(start_id);

        while let Some((current_id, depth)) = queue.pop() {
            if depth > max_depth {
                continue;
            }

            // Get current entity
            let entity_record = self.store.entity_get_by_id_scoped(current_id, source_id)?;

            // Count facts for this entity
            let fact_count = self.count_entity_facts_scoped(&current_id, source_id)?;

            entities.push(EntitySummary {
                id: current_id,
                name: entity_record.name.clone(),
                entity_type: entity_record.entity_type.clone(),
                fact_count,
                tags: entity_record.tags.clone(),
            });

            // Get relations based on direction
            let rels = self.get_relations_for_entity(&current_id, direction, source_id)?;

            for rel in rels {
                // Filter by relation type if specified
                if let Some(ref types) = relation_types
                    && !types.contains(&rel.relation_type.0)
                {
                    continue;
                }

                // Directional relation records always retain their persisted
                // source/target orientation, including reverse lookups. Pick
                // the endpoint opposite the current node before expanding.
                let next_id = if rel.source_id == current_id {
                    rel.target_id
                } else {
                    rel.source_id
                };
                if source_id.is_some()
                    && self.store.count_entity_facts_scoped(&next_id, source_id)? == 0
                {
                    continue;
                }

                relations.push(rel.clone());

                // Add the neighbouring endpoint to the queue if not visited.
                if !visited.contains(&next_id) {
                    visited.insert(next_id);
                    queue.push((next_id, depth + 1));
                }
            }
        }

        Ok(TraverseResult {
            entities,
            relations,
            visited_count: visited.len(),
        })
    }

    /// Find a path between two entities.
    pub fn path_find(&self, from_name: &str, to_name: &str) -> Result<Option<Vec<PathStep>>> {
        self.path_find_scoped(from_name, to_name, None)
    }

    /// Find a path whose entities are visible in an optional source
    /// namespace. `None` preserves the unscoped path search.
    pub fn path_find_scoped(
        &self,
        from_name: &str,
        to_name: &str,
        source_id: Option<&str>,
    ) -> Result<Option<Vec<PathStep>>> {
        let from_id = self.store.entity_get_scoped(from_name, source_id)?.id;
        let to_id = self.store.entity_get_scoped(to_name, source_id)?.id;

        if from_id == to_id {
            return Ok(Some(Vec::new()));
        }

        // BFS to find shortest path
        let mut visited: std::collections::HashSet<EntityId> = std::collections::HashSet::new();
        let mut queue: Vec<(EntityId, Vec<PathStep>)> = vec![(from_id, Vec::new())];
        visited.insert(from_id);

        while let Some((current_id, mut path)) = queue.pop() {
            let rels =
                self.get_relations_for_entity(&current_id, TraverseDirection::Forward, source_id)?;

            for rel in rels {
                let next_id = rel.target_id;

                if source_id.is_some()
                    && self.store.count_entity_facts_scoped(&next_id, source_id)? == 0
                {
                    continue;
                }

                if next_id == to_id {
                    path.push(PathStep {
                        from: current_id,
                        relation_type: rel.relation_type,
                        to: next_id,
                    });
                    return Ok(Some(path));
                }

                if !visited.contains(&next_id) {
                    visited.insert(next_id);
                    let mut new_path = path.clone();
                    new_path.push(PathStep {
                        from: current_id,
                        relation_type: rel.relation_type,
                        to: next_id,
                    });
                    queue.push((next_id, new_path));
                }
            }
        }

        Ok(None)
    }

    /// Get direct relations for an entity.
    fn get_relations_for_entity(
        &self,
        entity_id: &EntityId,
        direction: TraverseDirection,
        scope_source_id: Option<&str>,
    ) -> Result<Vec<RelationRecord>> {
        self.store
            .relations_get_by_id_scoped(entity_id, direction, scope_source_id)
    }

    fn count_entity_facts_scoped(
        &self,
        entity_id: &EntityId,
        source_id: Option<&str>,
    ) -> Result<u32> {
        self.store.count_entity_facts_scoped(entity_id, source_id)
    }
}
