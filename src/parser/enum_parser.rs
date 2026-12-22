// Enum parsing — extracted from item_parser.rs

use crate::lexer::Token;
use crate::parser::ast::*;
use crate::parser_impl::Parser;

impl Parser {
    /// Parse an enum item after its decorators and doc comment: consumes `enum`, records
    /// visibility and docs, and collects `@derive` identifiers by declaration.
    pub(crate) fn parse_enum_item(
        &mut self,
        decorators: &[Decorator],
        is_pub: bool,
        doc_comment: Option<String>,
    ) -> Result<Item<'static>, String> {
        self.advance();
        let mut enum_decl = self.parse_enum()?;
        enum_decl.is_pub = is_pub;
        enum_decl.doc_comment = doc_comment;
        for d in decorators.iter().filter(|d| d.is(DecoratorKind::Derive)) {
            d.collect_trait_identifiers(&mut enum_decl.derives);
        }
        Ok(Item::Enum {
            decl: enum_decl,
            location: self.current_location(),
        })
    }

    pub(crate) fn parse_enum(&mut self) -> Result<EnumDecl, String> {
        // Token::Enum already consumed in parse_item

        let name = if let Token::Ident(n) = self.current_token() {
            let name = n.clone();
            self.advance();
            name
        } else {
            return Err("Expected enum name".to_string());
        };

        // Parse type parameters: enum Option<T>, enum Result<T, E>
        let type_params = self.parse_type_params()?;

        self.expect(Token::LBrace)?;

        let mut variants = Vec::new();
        while self.current_token() != &Token::RBrace {
            // Collect doc comment for variant (if any)
            let doc_comment = self.collect_doc_comments();

            let variant_name = match self.current_token() {
                Token::Ident(n) => {
                    let name = n.clone();
                    self.advance();
                    name
                }
                // Allow type-keyword names as variant names (e.g. `string(string)` in EventDataValue)
                Token::String => {
                    self.advance();
                    "string".to_string()
                }
                _ => return Err("Expected variant name".to_string()),
            };

            let data = if self.current_token() == &Token::LParen {
                // Tuple-style variant: Variant(Type1, Type2, Type3)
                self.advance();

                let mut types = Vec::new();

                // Parse types separated by commas
                if self.current_token() != &Token::RParen {
                    loop {
                        types.push(self.parse_type()?);

                        if self.current_token() == &Token::Comma {
                            self.advance();
                            // Allow trailing comma
                            if self.current_token() == &Token::RParen {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }

                self.expect(Token::RParen)?;
                EnumVariantData::Tuple(types)
            } else if self.current_token() == &Token::LBrace {
                // Struct-style variant: Variant { field1: Type1, field2: Type2 }
                self.advance(); // consume {

                let mut fields = Vec::new();

                // Parse field: type pairs
                while self.current_token() != &Token::RBrace && self.current_token() != &Token::Eof
                {
                    // Parse field name
                    let field_name = if let Token::Ident(name) = self.current_token() {
                        let n = name.clone();
                        self.advance();
                        n
                    } else {
                        return Err(format!(
                            "Expected field name in struct variant (at {})",
                            self.pos_desc()
                        ));
                    };

                    self.expect(Token::Colon)?;

                    // Parse field type
                    let field_type = self.parse_type()?;

                    fields.push((field_name, field_type));

                    // Check for comma or end
                    if self.current_token() == &Token::Comma {
                        self.advance();
                        // Allow trailing comma
                        if self.current_token() == &Token::RBrace {
                            break;
                        }
                    } else {
                        break;
                    }
                }

                self.expect(Token::RBrace)?;
                EnumVariantData::Struct(fields)
            } else {
                EnumVariantData::Unit
            };

            variants.push(EnumVariant {
                name: variant_name,
                data,
                doc_comment,
            });

            if self.current_token() == &Token::Comma {
                self.advance();
            }
        }

        self.expect(Token::RBrace)?;

        Ok(EnumDecl {
            name,
            is_pub: false, // Will be set by parse_item() if pub keyword present
            type_params,
            variants,
            doc_comment: None, // Set by parse_item if doc comments present
            derives: Vec::new(), // Set by parse_item from `@derive(..)`
        })
    }
}
