#![feature(deref_patterns)]
//#![feature(smart_pointer_try_map)]
#![feature(try_entry)]

use std::{
    borrow::Cow,
    ffi::OsStr,
    fmt::{self, Display},
    fs, io,
    marker::PhantomData,
    path::{Path, PathBuf},
    rc::Rc,
};

use ariadne::Source;
use elsa::FrozenMap;

use crate::{
    analyze::{
        ErrorContext, Span,
        ast::{AST, FnDef, Item, parse::Parser},
        lex::{Lexer, Tokens},
        semantics::{
            self, InvalidProgram, TypeContext, ValidAST,
            types::{ParsedType, TypeId, TypeMap},
        },
    },
    ir::IR,
    platform::{
        arch::{Assembler, LinkableCode},
        bin::Executable,
    },
};

pub mod analyze;
pub mod files;
pub mod ir;
pub mod platform;
pub mod vm;

pub struct Compiler<E: Executable, A: Assembler> {
    err_ctx: ErrorContext,
    _marker: PhantomData<(E, A)>,
}

impl<E: Executable, A: Assembler> Compiler<E, A> {
    pub fn new(colorful_errors: bool) -> Self {
        Self {
            err_ctx: ErrorContext::new(colorful_errors),
            _marker: Default::default(),
        }
    }

    pub fn compile(
        mut self,
        path: impl AsRef<Path>,
        out_path: impl AsRef<Path>,
        print_ir: bool,
    ) -> Result<(), usize> {
        let path = Rc::from(path.as_ref());

        let mut sources = SourceCache::default();

        let Ok(code) = self.try_compile(path, &mut sources, print_ir) else {
            let errors = self.err_ctx.take_errors();
            errors.dump(&mut sources);
            return Err(errors.len());
        };

        E::default()
            .with_binary_identifier("dirthouse")
            .build(code, out_path);

        Ok(())
    }

    pub fn compile_for_vm(mut self, path: impl AsRef<Path>) -> Result<LinkableCode<A>, usize> {
        let path = Rc::from(path.as_ref());

        let mut sources = SourceCache::default();

        let Ok(code) = self.try_compile(path, &mut sources, false) else {
            let errors = self.err_ctx.take_errors();
            errors.dump(&mut sources);
            return Err(errors.len());
        };

        Ok(code)
    }

    fn try_compile(
        &mut self,
        filepath: Rc<Path>,
        sources: &mut SourceCache,
        print_ir: bool,
    ) -> Result<LinkableCode<A>, InvalidProgram> {
        let (ast, analyzer, main_fn) =
            StaticAnalyzer::new(sources, &mut self.err_ctx, true).check(filepath)?;
        let ir = IR::generate(ast, &analyzer);

        if print_ir {
            println!("{}", ir);
        }

        let code = A::assemble(ir, &main_fn);
        Ok(code)
    }
}

pub struct StaticAnalyzer<'s, 'e> {
    cache: &'s SourceCache,
    err_ctx: &'e mut ErrorContext,
    is_lsp: bool,
}

impl<'s, 'e> StaticAnalyzer<'s, 'e> {
    pub fn new(cache: &'s SourceCache, err_ctx: &'e mut ErrorContext, is_lsp: bool) -> Self {
        Self {
            cache,
            err_ctx,
            is_lsp,
        }
    }

    pub fn check(
        mut self,
        filepath: Rc<Path>,
    ) -> Result<(ValidAST<'s>, TypeContext<'s>, String), InvalidProgram> {
        let (ast, typemap, main_fn) = self.try_check(filepath)?;

        semantics::analyze(ast, typemap, &main_fn, self.err_ctx).map(|(ast, an)| (ast, an, main_fn))
    }

    fn try_check(
        &mut self,
        filepath: Rc<Path>,
    ) -> Result<(AST<'s, TypeId>, TypeMap, String), InvalidProgram> {
        let mut ast_vec = Vec::new();
        self.import_package(
            Rc::from(files::stdlib()),
            &mut ast_vec,
            (filepath.clone(), 0..1),
        )?;
        let main_package =
            self.import_package(filepath.clone(), &mut ast_vec, (filepath.clone(), 0..1))?;

        let (ast, typemap) =
            semantics::types::Resolver::new(self.err_ctx).resolve_and_combine(ast_vec);

        let main_fn = format!("{}::main", main_package);
        if !self.is_lsp
            && !ast
                .items
                .iter()
                .any(|item| matches!(item, Item::Function(FnDef { name, .. }) if name == &main_fn))
        {
            self.err_ctx
                .error((filepath.clone(), 0..1))
                .with_message("package must contain a main function at root level")
                .report();
        }

        if !self.err_ctx.is_empty() {
            return Err(InvalidProgram);
        }

        Ok((ast, typemap, main_fn))
    }

    fn import_package(
        &mut self,
        filepath: Rc<Path>,
        ast_vec: &mut Vec<AST<'s, (ParsedType<'s>, Span)>>,
        import_span: Span,
    ) -> Result<String, InvalidProgram> {
        let source = self.cache.get(filepath.as_ref()).map_err(|e| {
            self.err_ctx
                .error(import_span.clone())
                .with_message(format!("failed to import package: {:?}\n\n{}", filepath, e))
                .with_label(import_span, "package imported here")
                .report();

            InvalidProgram
        })?;

        let tokens = Lexer::lex(source.text(), filepath.clone(), self.err_ctx);
        let mut ast = Parser::parse(tokens, source.text(), filepath.clone(), self.err_ctx);

        let package = match (self.is_lsp, ast.package) {
            (false, None) => {
                self.err_ctx
                    .error((filepath.clone(), 0..1))
                    .with_message("main file needs to contain a package statement")
                    .report();
                return Err(InvalidProgram);
            }
            (false, Some(package)) => Cow::Borrowed(package),
            (true, package) => package
                .map(Cow::Borrowed)
                .or(filepath.as_ref().file_name().map(OsStr::to_string_lossy))
                .unwrap_or(Cow::Borrowed("?")),
        };
        for (submodule, decl_span) in ast.modules.iter() {
            let full_mod_path = format!("{}::{}", package, submodule);
            let mod_filepath = filepath
                .as_ref()
                .with_file_name(format!("{}.bl", submodule));

            self.import_module(
                Rc::from(mod_filepath),
                &full_mod_path,
                ast_vec,
                decl_span.clone(),
            )?;
        }

        ast.mangle(package.as_ref());
        ast_vec.push(ast);

        Ok(package.to_string())
    }

    fn import_module(
        &mut self,
        filepath: Rc<Path>,
        module: &str,
        ast_vec: &mut Vec<AST<'s, (ParsedType<'s>, Span)>>,
        decl_span: Span,
    ) -> Result<(), InvalidProgram> {
        let Ok(source) = self.cache.get(&filepath) else {
            self.err_ctx
                .error(decl_span.clone())
                .with_message(format!("failed to locate module {}", module))
                .with_label(decl_span, "module defined here")
                .report();

            return Err(InvalidProgram);
        };

        let tokens: Tokens<'s> = Lexer::lex(source.text(), filepath.clone(), self.err_ctx);
        let mut ast: AST<'s, (ParsedType<'s>, Span)> =
            Parser::parse(tokens, source.text(), filepath.clone(), self.err_ctx);

        for (submodule, import_span) in ast.modules.iter() {
            let full_mod_path = format!("{}::{}", module, submodule);
            let mod_filepath = filepath
                .as_ref()
                .with_file_name(format!("{}.bl", submodule));

            self.import_module(
                Rc::from(mod_filepath),
                &full_mod_path,
                ast_vec,
                import_span.clone(),
            )?;
        }

        ast.mangle(module);
        ast_vec.push(ast);

        Ok(())
    }
}

#[derive(Default)]
pub struct SourceCache {
    sources: FrozenMap<PathBuf, Box<Source>>,
}

impl SourceCache {
    pub fn get(&self, path: &Path) -> Result<&Source, io::Error> {
        if let Some(src) = self.sources.get(path) {
            return Ok(src);
        }

        fs::read_to_string(path).map(|src| {
            self.sources
                .insert(path.to_owned(), Box::new(Source::from(src)))
        })
    }

    pub fn get_mut(&mut self, path: &Path) -> Result<&mut Source, io::Error> {
        self.sources
            .as_mut()
            .entry(path.to_owned())
            .or_try_insert_with(|| fs::read_to_string(path).map(Source::from).map(Box::new))
            .map(Box::as_mut)
    }

    pub fn insert(&mut self, path: &Path, text: String) {
        self.sources
            .as_mut()
            .insert(path.to_owned(), Box::new(Source::from(text)));
    }
}

impl ariadne::Cache<Rc<Path>> for SourceCache {
    type Storage = String;

    fn fetch(&mut self, path: &Rc<Path>) -> Result<&Source<Self::Storage>, impl fmt::Debug> {
        self.get(path)
    }

    fn display<'a>(&self, path: &'a Rc<Path>) -> Option<impl Display + 'a> {
        path.to_str()
    }
}
