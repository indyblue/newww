//! Import and export declarations.

use crate::ast::*;
use crate::lexer::{PResult, T, err, sym, to_utf16};
use crate::parser::{Parser, for_each_name};

fn is_well_formed(s: &[u16]) -> bool {
    char::decode_utf16(s.iter().copied()).all(|c| c.is_ok())
}

/// One `a as b` item of `export { ... }`.
struct ExportItem {
    local: WStr,
    /// None when the local side is a string or reserved word.
    sym: Option<u32>,
    pos: u32,
    export: WStr,
}

impl Parser<'_> {
    fn expect_word(&mut self, word: u32) -> PResult<()> {
        if !self.is_word(word) {
            return self.unexpected();
        }
        self.next()
    }

    /// ModuleExportName: an identifier name or a well-formed string.
    fn module_export_name(&mut self) -> PResult<WStr> {
        let pos = self.tok.start;
        if self.tok.kind == T::String {
            let s = self.take_string()?;
            if !is_well_formed(&s) {
                return err(
                    pos,
                    "Invalid module export name: contains unpaired surrogate",
                );
            }
            return Ok(s);
        }
        if !self.at_identifier_name() {
            return self.unexpected();
        }
        let name = self.name(self.tok.sym);
        self.next()?;
        Ok(to_utf16(name.as_bytes()))
    }

    /// Module specifier, attributes and semicolon. Returns the index of the request.
    fn module_request(&mut self) -> PResult<u32> {
        let pos = self.tok.start;
        if self.tok.kind != T::String {
            return self.unexpected();
        }
        let specifier = self.take_string()?;
        let mut attributes: Vec<(WStr, WStr)> = Vec::new();
        if self.eat(T::With)? {
            self.expect(T::LBrace)?;
            while self.tok.kind != T::RBrace {
                let key_pos = self.tok.start;
                let key = if self.tok.kind == T::String {
                    self.take_string()?
                } else {
                    self.module_export_name()?
                };
                if attributes.iter().any(|(k, _)| *k == key) {
                    let key = String::from_utf16_lossy(&key);
                    return err(
                        key_pos,
                        format!("Import attributes has a duplicate key '{key}'"),
                    );
                }
                self.expect(T::Colon)?;
                if self.tok.kind != T::String {
                    return self.unexpected();
                }
                attributes.push((key, self.take_string()?));
                if !self.eat(T::Comma)? {
                    break;
                }
            }
            self.expect(T::RBrace)?;
        }
        self.semicolon()?;
        let requests = &mut self.module.requests;
        let same = |r: &ModuleRequest| r.specifier == specifier && r.attributes == attributes;
        if let Some(i) = requests.iter().position(same) {
            return Ok(i as u32);
        }
        requests.push(ModuleRequest {
            specifier,
            attributes,
            pos,
        });
        Ok(requests.len() as u32 - 1)
    }

    pub fn import_decl(&mut self) -> PResult<()> {
        self.next()?;
        if self.tok.kind == T::String {
            self.module_request()?;
            return Ok(());
        }
        let first = self.module.imports.len();
        let more = if self.tok.kind == T::Ident {
            self.import_binding(ImportName::Named(to_utf16(b"default")))?;
            self.eat(T::Comma)?
        } else {
            true
        };
        if more {
            if self.eat(T::Mul)? {
                self.expect_word(sym::AS)?;
                self.import_binding(ImportName::Namespace)?;
            } else {
                self.expect(T::LBrace)?;
                while self.tok.kind != T::RBrace {
                    self.import_specifier()?;
                    if !self.eat(T::Comma)? {
                        break;
                    }
                }
                self.expect(T::RBrace)?;
            }
        }
        self.expect_word(sym::FROM)?;
        let request = self.module_request()?;
        for entry in &mut self.module.imports[first..] {
            entry.request = request;
        }
        Ok(())
    }

    fn import_specifier(&mut self) -> PResult<()> {
        let is_ident = self.tok.kind == T::Ident;
        let tok = self.tok;
        if is_ident {
            let next = self.peek()?;
            let renamed = next.kind == T::Ident && next.sym == sym::AS && !next.escaped;
            if !renamed {
                let name = to_utf16(self.name(tok.sym).as_bytes());
                return self.import_binding(ImportName::Named(name));
            }
        }
        let name = self.module_export_name()?;
        if !self.is_word(sym::AS) {
            return if tok.kind == T::String {
                self.unexpected()
            } else {
                self.unexpected_token(&tok)
            };
        }
        self.next()?;
        self.import_binding(ImportName::Named(name))
    }

    /// Declares the local name at the current token. The request is filled in later.
    fn import_binding(&mut self, import: ImportName) -> PResult<()> {
        let (sym, pos) = self.binding_ident()?;
        if self.scopes.declare_import(sym).is_err() {
            return self.redeclared(&self.name(sym), pos);
        }
        let local = self.name(sym);
        self.module.imports.push(ImportEntry {
            request: 0,
            import,
            local,
            pos,
        });
        Ok(())
    }

    fn add_export(&mut self, name: &WStr, pos: u32) -> PResult<()> {
        if !self.exported.insert(name.clone()) {
            let name = String::from_utf16_lossy(name);
            return err(pos, format!("Duplicate export of '{name}'"));
        }
        Ok(())
    }

    /// Exports a top-level binding under a name.
    fn export_local(&mut self, sym: u32, pos: u32, export: WStr) -> PResult<()> {
        self.add_export(&export, pos)?;
        self.pending_exports.push((sym, pos, export));
        Ok(())
    }

    pub fn export_decl(&mut self) -> PResult<StmtKind> {
        self.next()?;
        let pos = self.tok.start;
        match self.tok.kind {
            T::Mul => {
                self.next()?;
                if self.is_word(sym::AS) {
                    self.next()?;
                    let export = self.module_export_name()?;
                    self.add_export(&export, pos)?;
                    self.expect_word(sym::FROM)?;
                    let request = self.module_request()?;
                    let import = ImportName::Namespace;
                    let entry = IndirectExport {
                        export,
                        request,
                        import,
                        pos,
                    };
                    self.module.indirect_exports.push(entry);
                } else {
                    self.expect_word(sym::FROM)?;
                    let request = self.module_request()?;
                    self.module.star_exports.push(request);
                }
                Ok(StmtKind::Empty)
            }
            T::LBrace => {
                self.export_list()?;
                Ok(StmtKind::Empty)
            }
            T::Default => {
                self.next()?;
                let stmt = self.export_default()?;
                let sym = match &stmt {
                    StmtKind::Function { func, .. } => func.name.as_ref(),
                    StmtKind::Class(class) => class.name.as_ref(),
                    _ => None,
                }
                .map_or(sym::DEFAULT_EXPORT, |name| self.lx.names.intern(name));
                self.export_local(sym, pos, to_utf16(b"default"))?;
                Ok(stmt)
            }
            _ => {
                let stmt = self.exported_declaration()?;
                let mut names = Vec::new();
                match &stmt {
                    StmtKind::Var { decls, .. } => {
                        for d in decls {
                            for_each_name(&d.target, &mut |name, pos| {
                                names.push((name.clone(), pos));
                                Ok(())
                            })?;
                        }
                    }
                    StmtKind::Function { func, .. } => {
                        names.extend(func.name.clone().map(|n| (n, pos)));
                    }
                    StmtKind::Class(class) => names.extend(class.name.clone().map(|n| (n, pos))),
                    _ => return self.unexpected(),
                }
                for (name, pos) in names {
                    let sym = self.lx.names.intern(&name);
                    self.export_local(sym, pos, to_utf16(name.as_bytes()))?;
                }
                Ok(stmt)
            }
        }
    }

    fn export_list(&mut self) -> PResult<()> {
        self.next()?;
        let mut items = Vec::new();
        while self.tok.kind != T::RBrace {
            let tok = self.tok;
            let local = self.module_export_name()?;
            let export = if self.is_word(sym::AS) {
                self.next()?;
                self.module_export_name()?
            } else {
                local.clone()
            };
            let sym = (tok.kind == T::Ident).then_some(tok.sym);
            items.push(ExportItem {
                local,
                sym,
                pos: tok.start,
                export,
            });
            if !self.eat(T::Comma)? {
                break;
            }
        }
        self.expect(T::RBrace)?;
        if self.is_word(sym::FROM) {
            self.next()?;
            let request = self.module_request()?;
            for ExportItem {
                local, pos, export, ..
            } in items
            {
                self.add_export(&export, pos)?;
                let import = ImportName::Named(local);
                self.module.indirect_exports.push(IndirectExport {
                    export,
                    request,
                    import,
                    pos,
                });
            }
            return Ok(());
        }
        self.semicolon()?;
        for item in items {
            let Some(sym) = item.sym else {
                return err(
                    item.pos,
                    "Unexpected reserved word or string in export list",
                );
            };
            self.check_ident(sym, item.pos)?;
            self.export_local(sym, item.pos, item.export)?;
        }
        Ok(())
    }
}
