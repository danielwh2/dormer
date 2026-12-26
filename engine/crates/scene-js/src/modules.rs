use crate::{Budget, LoadModule};
use rquickjs::{
    loader::{ImportAttributes, Loader, Resolver},
    module::Declared,
    Ctx, Error, Module, Result, Runtime,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

pub type Sources = Rc<RefCell<HashMap<String, Option<String>>>>;

// Large module graphs can exhaust the VM before it can commit its first DOM.
// The entry script has a separate host limit. Count each canonical import once.
const MAX_IMPORTED_BYTES: usize = 6 * 1024 * 1024;

// Only the host can supply a module. No filesystem, native or network loader is installed.
struct Resolve {
    source: LoadModule,
    pending: Sources,
    budget: Rc<Budget>,
}
struct Load {
    pending: Sources,
    budget: Rc<Budget>,
    imported_bytes: usize,
}

pub fn bind(rt: &Runtime, resolve: LoadModule, budget: Rc<Budget>) -> Sources {
    let pending = Sources::default();
    rt.set_loader(
        Resolve {
            source: resolve,
            pending: pending.clone(),
            budget: budget.clone(),
        },
        Load {
            pending: pending.clone(),
            budget,
            imported_bytes: 0,
        },
    );
    pending
}

pub fn declare<'js>(ctx: &Ctx<'js>, url: &str, code: &str) -> Result<Module<'js, Declared>> {
    let module = Module::declare(ctx.clone(), url, code)?;
    module.meta()?.set("url", url)?;
    Ok(module)
}

impl Resolver for Resolve {
    fn resolve<'js>(
        &mut self,
        _: &Ctx<'js>,
        base: &str,
        specifier: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> Result<String> {
        let (url, code) = self
            .budget
            .loading(|| (self.source)(base, specifier))
            .map_err(|e| Error::new_resolving_message(base, specifier, e))?;
        // QuickJS normalizes cached imports too. Keep only names after compilation.
        self.pending
            .borrow_mut()
            .entry(url.clone())
            .or_insert(Some(code));
        Ok(url)
    }
}

impl Loader for Load {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        url: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js, Declared>> {
        // Release the borrow before recursive imports resolve.
        let code = self
            .pending
            .borrow_mut()
            .get_mut(url)
            .and_then(Option::take)
            .ok_or_else(|| Error::new_loading(url))?;
        if code.len() > MAX_IMPORTED_BYTES - self.imported_bytes {
            self.pending.borrow_mut().remove(url);
            return Err(Error::new_loading_message(
                url,
                "Imported module sources exceed 6 MiB",
            ));
        }
        self.imported_bytes += code.len();
        self.budget.loading(|| declare(ctx, url, &code))
    }
}
