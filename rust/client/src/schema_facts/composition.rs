//! Contributing local declarations for one reading of a composed form schema.
//! Ordinary schema fact inspection retains its source-only composition result.
use super::*;

pub(crate) enum Reading {
    Nodes(Vec<NodeKey>),
    Choose(Value),
}

pub(crate) fn read(
    graph: &Graph,
    roots: &SchemaSelection,
    choices: Option<&[(NodeKey, Option<NodeKey>)]>,
    work: &mut FactWork<'_>,
) -> Result<Reading, Diagnostic> {
    read_branches(graph, roots, choices, work, true)
}

pub(crate) fn read_branches(
    graph: &Graph,
    roots: &SchemaSelection,
    choices: Option<&[(NodeKey, Option<NodeKey>)]>,
    work: &mut FactWork<'_>,
    alternatives: bool,
) -> Result<Reading, Diagnostic> {
    let mut nodes = Vec::new();
    enum Step {
        Visit(NodeKey, usize, usize),
        Exit(NodeKey),
    }
    let mut seen = HashMap::new();
    let mut active = HashSet::new();
    let mut pending: Vec<_> = roots.0.iter().map(|&n| Step::Visit(n, 0, 0)).collect();
    while let Some(step) = pending.pop() {
        let (node, depth, refs) = match step {
            Step::Visit(n, depth, refs) => (n, depth, refs),
            Step::Exit(n) => {
                active.remove(&n);
                continue;
            }
        };
        let value = graph.value(node);
        work.charge(1, &value)?;
        bound(
            0,
            depth,
            work.limits.schema_fact_depth,
            LimitKind::SchemaFactDepth,
        )
        .map_err(|e| value.locate(e))?;
        // A longer incoming path must still pass both depth limits. A back
        // edge contributes no new local declaration to this reading.
        if active.contains(&node)
            || seen
                .get(&node)
                .is_some_and(|&(d, r)| d >= depth && r >= refs)
        {
            continue;
        }
        let first_visit = seen.insert(node, (depth, refs)).is_none();
        active.insert(node);
        pending.push(Step::Exit(node));
        graph.schemas.check(node, graph)?;
        let profile = &graph.schemas.scope(node).expect("checked").profile;
        for (keyword, kind) in [
            ("$ref", SchemaReferenceKind::Ref),
            ("$dynamicRef", SchemaReferenceKind::DynamicRef),
        ] {
            if keyword == "$dynamicRef" && !profile.modern() {
                continue;
            }
            if let Some(edge) = value.get(keyword) {
                work.charge(edge.as_str().map_or(1, |s| s.len() + 1), &edge)?;
                bound(
                    0,
                    refs + 1,
                    work.limits.reference_steps,
                    LimitKind::ReferenceDepth,
                )
                .map_err(|e| edge.locate(e))?;
                let target = graph.schema_target(node, key(&edge), kind, work.cancellation)?;
                if target.dynamic {
                    return Err(crate::schema::schema_error(
                        &edge,
                        Code::UnsupportedSchema,
                        SchemaReason::RequiresDynamicScope,
                    ));
                }
                pending.push(Step::Visit(target.target, depth + 1, refs + 1));
            }
        }
        if !profile.modern() && value.get("$ref").is_some() {
            continue;
        }
        if first_visit {
            nodes.push(node);
        }
        for keyword in ["allOf", "oneOf", "anyOf"] {
            if !alternatives && keyword != "allOf" {
                continue;
            }
            let Some(site) = value.get(keyword) else {
                continue;
            };
            let children = site
                .elements()
                .filter(|a| a.len() > 0)
                .ok_or_else(|| site.error(Code::InvalidDeclaration))?;
            if keyword != "allOf"
                && let Some(choices) = choices
            {
                work.charge(choices.len() + 1, &site)?;
                let Some((_, child)) = choices.iter().find(|(n, _)| *n == key(&site)) else {
                    return Ok(Reading::Choose(site.clone()));
                };
                if let Some(child) = child {
                    pending.push(Step::Visit(*child, depth + 1, refs));
                }
            } else {
                for child in children {
                    work.charge(1, &child)?;
                    pending.push(Step::Visit(key(&child), depth + 1, refs));
                }
            }
        }
    }
    Ok(Reading::Nodes(nodes))
}

/// What a query found, and the declarations that say it.
pub(crate) type LocalFacts = (Option<FactValue>, Vec<NodeKey>);

/// Merge just the local facts: the reading already accounted for references and applicators.
pub(crate) fn local(
    graph: &Graph,
    nodes: &[NodeKey],
    query: FactQuery<'_>,
    work: &mut FactWork<'_>,
    source: &Value,
) -> Result<LocalFacts, Diagnostic> {
    let mut result = Accumulator::default();
    for &node in nodes {
        let value = graph.value(node);
        let profile = &graph.schemas.scope(node).expect("checked").profile;
        if value.as_bool() == Some(false) && !matches!(query, FactQuery::Property(_)) {
            return Err(crate::schema::schema_error(
                &value,
                Code::UnsupportedSchema,
                SchemaReason::ProhibitingSchema,
            ));
        }
        if let Some(stop) = result.add_local(&value, profile, &query, work)? {
            return crate::form_description::fact_result(graph, stop, source);
        }
    }
    crate::form_description::fact_result(graph, result.finish(), source)
}

/// The local facts of one reading, or why no value can satisfy it: it holds `false`, or its
/// types have none in common. Any other error ends the query.
pub(crate) fn possible(
    graph: &Graph,
    nodes: &[NodeKey],
    query: FactQuery<'_>,
    work: &mut FactWork<'_>,
    source: &Value,
) -> Result<Result<LocalFacts, Diagnostic>, Diagnostic> {
    let impossible = |error: &Diagnostic| match error.reason() {
        Some(DiagnosticReason::Schema(SchemaReason::ProhibitingSchema)) => true,
        Some(DiagnosticReason::Schema(SchemaReason::ConflictingFacts)) => query == FactQuery::Types,
        _ => false,
    };
    let refusal = match local(graph, nodes, query, work, source) {
        Err(error) if impossible(&error) => error,
        result => return result.map(Ok),
    };
    // It was read only up to there, and a malformed declaration after that still refuses.
    for node in nodes {
        if let Err(error) = local(graph, std::slice::from_ref(node), query, work, source)
            && !impossible(&error)
        {
            return Err(error);
        }
    }
    Ok(Err(refusal))
}

/// Visit each possible reading without retaining the Cartesian product.
pub(crate) fn each(
    graph: &Graph,
    roots: &SchemaSelection,
    work: &mut FactWork<'_>,
    mut visit: impl FnMut(&[NodeKey], &mut FactWork<'_>) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    let mut pending = vec![Vec::new()];
    while let Some(choices) = pending.pop() {
        match read(graph, roots, Some(&choices), work)? {
            Reading::Nodes(nodes) => visit(&nodes, work)?,
            Reading::Choose(site) => {
                for child in site.elements().expect("checked alternatives") {
                    work.charge(choices.len() + 1, &site)?;
                    let mut branch = choices.clone();
                    branch.push((key(&site), Some(key(&child))));
                    pending.push(branch);
                }
            }
        }
    }
    Ok(())
}
