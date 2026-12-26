//! Boa's module loader, fed by source answers from the engine.
//!
//! The realm owns this loader and therefore owns every Boa [`Module`]. The engine owns URLs and
//! network replies; this file only translates between raw import requests and parsed modules.

use std::cell::RefCell;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;

use boa_engine::{
    js_string,
    module::{ModuleLoader, Referrer, SimpleModuleLoader},
    object::JsObject,
    Context, JsNativeError, JsResult, Module, Source,
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{ModuleRequest, ModuleSource};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ModuleKey {
    url: String,
    attributes: Vec<(String, String)>,
}

#[derive(Default)]
struct ModuleState {
    /// The document address, used for an import from a classic script.
    document_url: String,
    /// Successful and failed answers, keyed by the engine's canonical module URL.
    answers: FxHashMap<String, Result<String, String>>,
    /// Raw import request to canonical module URL.
    aliases: FxHashMap<ModuleRequest, String>,
    /// Parsed modules by URL and import attributes, and the reverse identity map used for referrers.
    modules: FxHashMap<ModuleKey, Module>,
    urls: FxHashMap<Module, String>,
    /// Static imports, from the importing module to each module it loaded.
    imports: FxHashMap<Module, Vec<Module>>,
    /// Modules whose evaluation has started. Their graphs are never loaded or evaluated twice.
    evaluated: FxHashSet<Module>,
    /// Requests for which the engine has not supplied an answer yet.
    missing: Vec<ModuleRequest>,
}

/// A module loader whose source map is advanced between engine pumps.
pub(crate) struct FritsModuleLoader {
    state: RefCell<ModuleState>,
    /// Boa's original default for dynamic imports initiated by classic scripts.
    fallback: Option<Rc<SimpleModuleLoader>>,
}

impl FritsModuleLoader {
    pub(crate) fn new() -> Self {
        FritsModuleLoader {
            state: RefCell::new(ModuleState::default()),
            fallback: SimpleModuleLoader::new(Path::new(".")).ok().map(Rc::new),
        }
    }

    pub(crate) fn set_document_url(&self, url: String) {
        self.state.borrow_mut().document_url = url;
    }

    /// Add a root answer or answers to imports discovered by an earlier loading attempt.
    pub(crate) fn apply_sources(&self, sources: impl IntoIterator<Item = ModuleSource>) {
        let mut state = self.state.borrow_mut();
        let mut changed = FxHashSet::default();
        for source in sources {
            let answer = match source.error {
                Some(error) => Err(error),
                None => Ok(source.text),
            };
            if state
                .answers
                .get(&source.url)
                .is_some_and(|previous| previous != &answer)
            {
                changed.insert(source.url.clone());
            }
            state.answers.insert(source.url.clone(), answer);
            if let Some(request) = source.request {
                state.aliases.insert(request, source.url);
            }
        }
        if !changed.is_empty() {
            Self::invalidate_changed(&mut state, &changed);
        }
    }

    /// A changed answer invalidates its unfinished modules and the unfinished parents that
    /// imported them. Evaluated modules stay cached: evaluation is deliberately not retried.
    fn invalidate_changed(state: &mut ModuleState, changed: &FxHashSet<String>) {
        let mut remove = FxHashSet::default();
        for (key, module) in &state.modules {
            if changed.contains(&key.url) && !state.evaluated.contains(module) {
                remove.insert(module.clone());
            }
        }
        loop {
            let mut added = false;
            for (parent, imports) in &state.imports {
                if state.evaluated.contains(parent)
                    || remove.contains(parent)
                    || !imports.iter().any(|module| remove.contains(module))
                {
                    continue;
                }
                added |= remove.insert(parent.clone());
            }
            if !added {
                break;
            }
        }
        let stale: Vec<Module> = state
            .modules
            .iter()
            .filter(|(_, module)| remove.contains(*module))
            .map(|(_, module)| module.clone())
            .collect();
        for module in stale {
            state.urls.remove(&module);
        }
        state.modules.retain(|_, module| !remove.contains(module));
        state.imports.retain(|parent, imports| {
            if remove.contains(parent) {
                return false;
            }
            imports.retain(|module| !remove.contains(module));
            true
        });
    }

    /// Mark a root and all of its static dependencies as evaluated once evaluation starts.
    pub(crate) fn mark_evaluated(&self, root: &Module) {
        let mut state = self.state.borrow_mut();
        let mut pending = vec![root.clone()];
        while let Some(module) = pending.pop() {
            if !state.evaluated.insert(module.clone()) {
                continue;
            }
            if let Some(imports) = state.imports.get(&module) {
                pending.extend(imports.iter().cloned());
            }
        }
    }

    /// Parse or retrieve the root module after its source answer has been applied.
    pub(crate) fn load_root(&self, root: &ModuleSource, context: &mut Context) -> JsResult<Module> {
        if let Some(error) = &root.error {
            return Err(JsNativeError::typ().with_message(error.clone()).into());
        }
        self.load_url(&root.url, None, context)
    }

    fn load_url(
        &self,
        url: &str,
        request: Option<ModuleRequest>,
        context: &mut Context,
    ) -> JsResult<Module> {
        let mut attributes = request
            .as_ref()
            .map(|request| request.attributes.clone())
            .unwrap_or_default();
        attributes.sort();
        let key = ModuleKey {
            url: url.to_string(),
            attributes: attributes.clone(),
        };
        if let Some(module) = self.state.borrow().modules.get(&key).cloned() {
            return Ok(module);
        }
        let answer = self.state.borrow().answers.get(url).cloned();
        let Some(answer) = answer else {
            if let Some(request) = request {
                self.record_missing(request);
            }
            return Err(JsNativeError::typ()
                .with_message(format!("module source is not available: {url}"))
                .into());
        };
        let text = match answer {
            Ok(text) => text,
            Err(error) => return Err(JsNativeError::typ().with_message(error).into()),
        };
        let module = if let Some((_, kind)) = attributes.iter().find(|(name, _)| name == "type") {
            if kind != "json" {
                return Err(JsNativeError::typ()
                    .with_message(format!(
                        "unsupported module type `{kind}` for module `{url}`"
                    ))
                    .into());
            }
            Module::parse_json(js_string!(text.as_str()), context)?
        } else {
            Module::parse(
                Source::from_bytes(text.as_bytes()).with_path(Path::new(url)),
                None,
                context,
            )?
        };
        let mut state = self.state.borrow_mut();
        state.urls.insert(module.clone(), url.to_string());
        state.modules.insert(key, module.clone());
        Ok(module)
    }

    fn record_missing(&self, request: ModuleRequest) {
        let mut state = self.state.borrow_mut();
        if !state.missing.contains(&request) {
            state.missing.push(request);
        }
    }

    pub(crate) fn take_missing(&self) -> Vec<ModuleRequest> {
        std::mem::take(&mut self.state.borrow_mut().missing)
    }
}

impl ModuleLoader for FritsModuleLoader {
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: boa_engine::module::ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> impl Future<Output = JsResult<Module>> {
        async move {
            if !matches!(&referrer, Referrer::Module(_)) {
                if let Some(fallback) = self.fallback.clone() {
                    return fallback
                        .load_imported_module(referrer, request, context)
                        .await;
                }
                return Err(JsNativeError::typ()
                    .with_message("module resolution is disabled for this context")
                    .into());
            }
            let result = (|| {
                let referrer_url = match &referrer {
                    Referrer::Module(module) => self.state.borrow().urls.get(module).cloned(),
                    // A dynamic import from a classic script starts at the document address.
                    _ => Some(self.state.borrow().document_url.clone()),
                };
                let Some(referrer_url) = referrer_url else {
                    return Err(JsNativeError::typ()
                        .with_message("the importing module has no engine address")
                        .into());
                };
                let request = ModuleRequest {
                    referrer: referrer_url,
                    specifier: request.specifier().to_std_string_escaped(),
                    attributes: request
                        .attributes()
                        .iter()
                        .map(|attribute| {
                            (
                                attribute.key().to_std_string_escaped(),
                                attribute.value().to_std_string_escaped(),
                            )
                        })
                        .collect(),
                };
                let url = self.state.borrow().aliases.get(&request).cloned();
                let Some(url) = url else {
                    self.record_missing(request.clone());
                    return Err(JsNativeError::typ()
                        .with_message(format!(
                            "module source was not supplied for `{}`",
                            request.specifier
                        ))
                        .into());
                };
                let module = self.load_url(&url, Some(request), &mut context.borrow_mut())?;
                if let Referrer::Module(referrer) = referrer {
                    let mut state = self.state.borrow_mut();
                    let imports = state.imports.entry(referrer).or_default();
                    if !imports.contains(&module) {
                        imports.push(module.clone());
                    }
                }
                Ok(module)
            })();
            result
        }
    }

    fn init_import_meta(
        self: Rc<Self>,
        import_meta: &JsObject,
        module: &Module,
        context: &mut Context,
    ) {
        let Some(url) = self.state.borrow().urls.get(module).cloned() else {
            return;
        };
        let _ =
            import_meta.create_data_property_or_throw(js_string!("url"), js_string!(url), context);
    }
}
