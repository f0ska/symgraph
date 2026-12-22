use std::collections::BTreeMap;

use mago_analyzer::artifacts::editor::{EditorFileData, MethodReference};

pub(super) struct MethodReferences<'a>(BTreeMap<(u32, u32), Vec<&'a MethodReference>>);

impl<'a> MethodReferences<'a> {
    pub(super) fn new(editor: &'a EditorFileData) -> Self {
        let mut methods = BTreeMap::<_, Vec<_>>::new();
        for reference in &editor.methods {
            methods
                .entry(reference.expression_span)
                .or_default()
                .push(reference);
        }
        Self(methods)
    }

    pub(super) fn at(&self, span: (u32, u32)) -> &[&'a MethodReference] {
        self.0.get(&span).map(Vec::as_slice).unwrap_or_default()
    }
}
