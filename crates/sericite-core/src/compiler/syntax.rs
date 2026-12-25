use super::{CompileSession, Error};
use crate::error::ResourceKind;
use crate::fstring::Conversion;
use crate::isa::CompareOp;
use crate::value::{ContractTag, SequenceKind};

#[derive(Debug)]
pub(crate) enum ContractExpr {
    Atom(ContractTag),
    Schema(String),
    NullableAtom(ContractTag),
    NullableSchema(String),
}

impl ContractExpr {
    pub(crate) fn source(&self) -> &str {
        match self {
            Self::Atom(tag) | Self::NullableAtom(tag) => tag.name(),
            Self::Schema(name) | Self::NullableSchema(name) => name,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum AugmentedOperator {
    Add,
    Subtract,
    Multiply,
    FloorDivide,
    Divide,
    Modulo,
    Power,
}

#[derive(Debug)]
pub(crate) struct Parameter {
    pub(crate) name: String,
    pub(crate) annotation: Option<ContractExpr>,
    pub(crate) default: Option<ExpressionId>,
}

#[derive(Debug)]
pub(crate) struct SchemaFieldNode {
    pub(crate) name: String,
    pub(crate) annotation: Option<ContractExpr>,
    pub(crate) default: Option<ExpressionId>,
}

#[derive(Debug, Default)]
pub(crate) struct VariadicParameter {
    pub(crate) name: String,
    pub(crate) annotation: Option<ContractExpr>,
}

#[derive(Debug, Default)]
pub(crate) struct Parameters {
    pub(crate) ordinary: Vec<Parameter>,
    pub(crate) varargs: Option<VariadicParameter>,
    pub(crate) kwargs: Option<VariadicParameter>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExpressionId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StatementId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TargetId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FStringPartsId(u32);

#[derive(Debug)]
pub(crate) enum Target {
    Name(String),
    Tuple(Vec<TargetId>),
}

#[derive(Debug)]
pub(crate) enum Place {
    Name(String),
    Index {
        target: ExpressionId,
        index: ExpressionId,
    },
    Attribute {
        target: ExpressionId,
        name: String,
    },
}

#[derive(Debug)]
pub(crate) enum AssignmentTarget {
    Pattern(TargetId),
    Place(Place),
}

#[derive(Debug)]
pub(crate) struct Argument {
    pub(crate) value: ExpressionId,
    pub(crate) kind: ArgumentKind,
}

#[derive(Debug)]
pub(crate) enum ArgumentKind {
    Positional,
    Keyword(String),
    ExpandSequence,
    ExpandMapping,
}

#[derive(Debug)]
pub(crate) struct ComprehensionClause {
    pub(crate) target: TargetId,
    pub(crate) iterable: ExpressionId,
    pub(crate) conditions: Vec<ExpressionId>,
}

#[derive(Debug)]
pub(crate) enum Expression {
    None,
    Bool(bool),
    Integer(String),
    Float(String),
    String(String),
    FString(FStringPartsId),
    Name(String),
    Sequence {
        kind: SequenceKind,
        elements: Vec<ExpressionId>,
    },
    Dict {
        entries: Vec<(ExpressionId, ExpressionId)>,
    },
    ListComprehension {
        element: ExpressionId,
        clauses: Vec<ComprehensionClause>,
    },
    DictComprehension {
        key: ExpressionId,
        value: ExpressionId,
        clauses: Vec<ComprehensionClause>,
    },
    Index {
        target: ExpressionId,
        index: ExpressionId,
    },
    GetAttribute {
        target: ExpressionId,
        name: String,
    },
    Slice {
        target: ExpressionId,
        start: Option<ExpressionId>,
        stop: Option<ExpressionId>,
        step: Option<ExpressionId>,
    },
    Len(ExpressionId),
    NativeCall {
        name: String,
        arguments: Vec<Argument>,
    },
    Print {
        arguments: Vec<Argument>,
    },
    Call {
        target: ExpressionId,
        arguments: Vec<Argument>,
    },
    ResultElse {
        value: ExpressionId,
        fallback: ExpressionId,
    },
    Not(ExpressionId),
    And(ExpressionId, ExpressionId),
    Or(ExpressionId, ExpressionId),
    Conditional {
        value: ExpressionId,
        condition: ExpressionId,
        fallback: ExpressionId,
    },
    Add(ExpressionId, ExpressionId),
    Subtract(ExpressionId, ExpressionId),
    Multiply(ExpressionId, ExpressionId),
    FloorDivide(ExpressionId, ExpressionId),
    Divide(ExpressionId, ExpressionId),
    Modulo(ExpressionId, ExpressionId),
    Power(ExpressionId, ExpressionId),
    Negate(ExpressionId),
    Compare(ExpressionId, ExpressionId, CompareOp),
    Contains {
        item: ExpressionId,
        container: ExpressionId,
        negated: bool,
    },
}

#[derive(Debug)]
pub(crate) struct Statement {
    pub(crate) kind: StatementKind,
    pub(crate) line: u32,
}

#[derive(Debug)]
pub(crate) struct ExceptClause {
    pub(crate) filters: Option<Vec<crate::error::ErrorKind>>,
    pub(crate) binding: Option<String>,
    pub(crate) body: Vec<StatementId>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ForSource {
    In(ExpressionId),
    By(ExpressionId),
}

impl ForSource {
    pub(crate) fn expression(self) -> ExpressionId {
        match self {
            Self::In(expression) | Self::By(expression) => expression,
        }
    }
}

#[derive(Debug)]
pub(crate) enum StatementKind {
    ImportAddon(Vec<(String, String)>),
    ImportModule {
        source: String,
        local: String,
        aliased: bool,
    },
    ImportFrom {
        source: String,
        level: u32,
        bindings: Vec<(String, String)>,
    },
    Assignment {
        target: AssignmentTarget,
        value: ExpressionId,
        else_body: Option<Vec<StatementId>>,
    },
    ChainAssignment {
        targets: Vec<TargetId>,
        value: ExpressionId,
    },
    AugmentedAssignment {
        target: Place,
        operator: AugmentedOperator,
        value: ExpressionId,
    },
    Scope {
        global: bool,
        names: Vec<String>,
    },
    AnnotatedAssignment {
        name: String,
        annotation: ContractExpr,
        value: ExpressionId,
    },
    Schema {
        name: String,
        factory: Option<String>,
        fields: Vec<SchemaFieldNode>,
    },
    Pass,
    Expression(ExpressionId),
    Function {
        name: String,
        parameters: Parameters,
        decorators: Vec<ExpressionId>,
        return_annotation: Option<ContractExpr>,
        body: Vec<StatementId>,
        nodes: usize,
        body_nodes: usize,
    },
    Return(Option<ExpressionId>),
    If {
        branches: Vec<(ExpressionId, Vec<StatementId>)>,
        else_body: Vec<StatementId>,
    },
    While {
        test: ExpressionId,
        body: Vec<StatementId>,
        else_body: Vec<StatementId>,
    },
    For {
        target: TargetId,
        source: ForSource,
        body: Vec<StatementId>,
        else_body: Vec<StatementId>,
    },
    Try {
        body: Vec<StatementId>,
        handlers: Vec<ExceptClause>,
        else_body: Vec<StatementId>,
        finally_body: Vec<StatementId>,
    },
    Raise(Option<ExpressionId>),
    Break,
    Continue,
}

#[derive(Debug)]
pub(crate) struct ExpressionPart {
    pub value: ExpressionId,
    pub conversion: Conversion,
    pub debug: Option<String>,
    pub spec: Option<FStringPartsId>,
}

#[derive(Debug)]
pub(crate) enum FStringPart {
    Text(String),
    Expression(ExpressionPart),
}

#[derive(Debug, Default)]
pub(crate) struct Syntax {
    expressions: Vec<Expression>,
    expression_heights: Vec<u32>,
    statements: Vec<Statement>,
    statement_heights: Vec<u32>,
    targets: Vec<Target>,
    target_heights: Vec<u32>,
    fstring_parts: Vec<Vec<FStringPart>>,
    fstring_heights: Vec<u32>,
}

#[derive(Debug)]
pub(crate) struct ParsedModule {
    pub(crate) syntax: Syntax,
    pub(crate) statements: Vec<StatementId>,
    pub(crate) nodes: usize,
    pub(crate) compound: bool,
}

fn nesting_error() -> Error {
    Error::compile_resource(ResourceKind::SyntaxNesting, "syntax nesting limit exceeded")
}

impl Syntax {
    pub(crate) fn expression(&self, id: ExpressionId) -> &Expression {
        &self.expressions[id.0 as usize]
    }

    pub(crate) fn statement(&self, id: StatementId) -> &Statement {
        &self.statements[id.0 as usize]
    }

    pub(crate) fn target(&self, id: TargetId) -> &Target {
        &self.targets[id.0 as usize]
    }

    pub(crate) fn fstring_parts(&self, id: FStringPartsId) -> &[FStringPart] {
        &self.fstring_parts[id.0 as usize]
    }

    fn expression_height(&self, id: ExpressionId) -> u32 {
        self.expression_heights[id.0 as usize]
    }

    fn statement_height(&self, id: StatementId) -> u32 {
        self.statement_heights[id.0 as usize]
    }

    fn target_height(&self, id: TargetId) -> u32 {
        self.target_heights[id.0 as usize]
    }

    fn place_height(&self, place: &Place) -> u32 {
        match place {
            Place::Name(_) => 1,
            Place::Index { target, index } => self
                .expression_height(*target)
                .max(self.expression_height(*index))
                .saturating_add(1),
            Place::Attribute { target, .. } => self.expression_height(*target).saturating_add(1),
        }
    }

    fn assignment_target_height(&self, target: &AssignmentTarget) -> u32 {
        match target {
            AssignmentTarget::Pattern(target) => self.target_height(*target),
            AssignmentTarget::Place(place) => self.place_height(place),
        }
    }

    fn fstring_height(&self, id: FStringPartsId) -> u32 {
        self.fstring_heights[id.0 as usize]
    }

    fn body_height(&self, body: &[StatementId]) -> u32 {
        body.iter()
            .map(|statement| self.statement_height(*statement))
            .max()
            .unwrap_or(0)
    }

    fn expression_node_height(&self, expression: &Expression) -> u32 {
        let mut height = 1;
        macro_rules! include {
            ($child:expr) => {
                height = height.max(self.expression_height($child).saturating_add(1))
            };
        }
        match expression {
            Expression::None
            | Expression::Bool(_)
            | Expression::Integer(_)
            | Expression::Float(_)
            | Expression::String(_)
            | Expression::Name(_) => {}
            Expression::FString(parts) => {
                height = height.max(self.fstring_height(*parts).saturating_add(1));
            }
            Expression::Sequence { elements, .. } => {
                for element in elements {
                    include!(*element);
                }
            }
            Expression::Dict { entries } => {
                for (key, value) in entries {
                    include!(*key);
                    include!(*value);
                }
            }
            Expression::ListComprehension { element, clauses } => {
                include!(*element);
                for clause in clauses {
                    height = height.max(self.target_height(clause.target).saturating_add(1));
                    include!(clause.iterable);
                    for condition in &clause.conditions {
                        include!(*condition);
                    }
                }
            }
            Expression::DictComprehension {
                key,
                value,
                clauses,
            } => {
                include!(*key);
                include!(*value);
                for clause in clauses {
                    height = height.max(self.target_height(clause.target).saturating_add(1));
                    include!(clause.iterable);
                    for condition in &clause.conditions {
                        include!(*condition);
                    }
                }
            }
            Expression::Index { target, index } => {
                include!(*target);
                include!(*index);
            }
            Expression::GetAttribute { target, .. }
            | Expression::Len(target)
            | Expression::Not(target)
            | Expression::Negate(target) => include!(*target),
            Expression::Slice {
                target,
                start,
                stop,
                step,
            } => {
                include!(*target);
                for bound in [start, stop, step].into_iter().flatten() {
                    include!(*bound);
                }
            }
            Expression::NativeCall { arguments, .. } | Expression::Print { arguments } => {
                for argument in arguments {
                    include!(argument.value);
                }
            }
            Expression::Call { target, arguments } => {
                include!(*target);
                for argument in arguments {
                    include!(argument.value);
                }
            }
            Expression::ResultElse { value, fallback } => {
                include!(*value);
                include!(*fallback);
            }
            Expression::And(left, right)
            | Expression::Or(left, right)
            | Expression::Add(left, right)
            | Expression::Subtract(left, right)
            | Expression::Multiply(left, right)
            | Expression::FloorDivide(left, right)
            | Expression::Divide(left, right)
            | Expression::Modulo(left, right)
            | Expression::Power(left, right)
            | Expression::Compare(left, right, _) => {
                include!(*left);
                include!(*right);
            }
            Expression::Conditional {
                value,
                condition,
                fallback,
            } => {
                include!(*value);
                include!(*condition);
                include!(*fallback);
            }
            Expression::Contains {
                item, container, ..
            } => {
                include!(*item);
                include!(*container);
            }
        }
        height
    }

    pub(crate) fn push_expression(
        &mut self,
        expression: Expression,
        session: &mut CompileSession<'_>,
    ) -> Result<ExpressionId, Error> {
        let height = self.expression_node_height(&expression);
        if height > session.max_syntax_nesting() {
            return Err(nesting_error());
        }
        let id = ExpressionId(
            u32::try_from(self.expressions.len())
                .map_err(|_| Error::internal("expression index overflow"))?,
        );
        session.push_temporary(&mut self.expressions, expression)?;
        session.push_temporary(&mut self.expression_heights, height)?;
        Ok(id)
    }

    pub(crate) fn push_target(
        &mut self,
        target: Target,
        session: &mut CompileSession<'_>,
    ) -> Result<TargetId, Error> {
        let height = match &target {
            Target::Name(_) => 1,
            Target::Tuple(targets) => targets
                .iter()
                .map(|target| self.target_height(*target).saturating_add(1))
                .max()
                .unwrap_or(1),
        };
        if height > session.max_syntax_nesting() {
            return Err(nesting_error());
        }
        let id = TargetId(
            u32::try_from(self.targets.len())
                .map_err(|_| Error::internal("target index overflow"))?,
        );
        session.push_temporary(&mut self.targets, target)?;
        session.push_temporary(&mut self.target_heights, height)?;
        Ok(id)
    }

    pub(crate) fn push_fstring_parts(
        &mut self,
        parts: Vec<FStringPart>,
        session: &mut CompileSession<'_>,
    ) -> Result<FStringPartsId, Error> {
        let mut height = 1;
        for part in &parts {
            if let FStringPart::Expression(part) = part {
                height = height.max(self.expression_height(part.value));
                if let Some(spec) = part.spec {
                    height = height.max(self.fstring_height(spec).saturating_add(1));
                }
            }
        }
        if height > session.max_syntax_nesting() {
            return Err(nesting_error());
        }
        let id = FStringPartsId(
            u32::try_from(self.fstring_parts.len())
                .map_err(|_| Error::internal("f-string part index overflow"))?,
        );
        session.push_temporary(&mut self.fstring_parts, parts)?;
        session.push_temporary(&mut self.fstring_heights, height)?;
        Ok(id)
    }

    pub(crate) fn push_statement(
        &mut self,
        statement: Statement,
        session: &mut CompileSession<'_>,
    ) -> Result<StatementId, Error> {
        let mut height = 0;
        let include_expression = |height: &mut u32, expression| {
            *height = (*height).max(self.expression_height(expression));
        };
        match &statement.kind {
            StatementKind::ImportAddon(_)
            | StatementKind::ImportModule { .. }
            | StatementKind::ImportFrom { .. }
            | StatementKind::Scope { .. }
            | StatementKind::Pass
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Return(None)
            | StatementKind::Raise(None) => height = 1,
            StatementKind::Assignment {
                target,
                value,
                else_body,
            } => {
                include_expression(&mut height, *value);
                height = height.max(self.assignment_target_height(target));
                if let Some(body) = else_body {
                    height = height.max(self.body_height(body).saturating_add(1));
                }
            }
            StatementKind::ChainAssignment { targets, value } => {
                include_expression(&mut height, *value);
                for target in targets {
                    height = height.max(self.target_height(*target));
                }
            }
            StatementKind::AugmentedAssignment { target, value, .. } => {
                height = height.max(self.place_height(target));
                include_expression(&mut height, *value);
            }
            StatementKind::AnnotatedAssignment { value, .. }
            | StatementKind::Expression(value)
            | StatementKind::Return(Some(value))
            | StatementKind::Raise(Some(value)) => include_expression(&mut height, *value),
            StatementKind::Schema { fields, .. } => {
                height = 1;
                for field in fields {
                    if let Some(default) = field.default {
                        include_expression(&mut height, default);
                    }
                }
            }
            StatementKind::Function {
                parameters,
                decorators,
                body,
                ..
            } => {
                for parameter in &parameters.ordinary {
                    if let Some(default) = parameter.default {
                        include_expression(&mut height, default);
                    }
                }
                for decorator in decorators {
                    include_expression(&mut height, *decorator);
                }
                height = height.max(self.body_height(body).saturating_add(1));
            }
            StatementKind::If {
                branches,
                else_body,
            } => {
                for (test, body) in branches {
                    include_expression(&mut height, *test);
                    height = height.max(self.body_height(body).saturating_add(1));
                }
                height = height.max(self.body_height(else_body).saturating_add(1));
            }
            StatementKind::While {
                test,
                body,
                else_body,
            } => {
                include_expression(&mut height, *test);
                height = height.max(self.body_height(body).saturating_add(1));
                height = height.max(self.body_height(else_body).saturating_add(1));
            }
            StatementKind::For {
                target,
                source,
                body,
                else_body,
            } => {
                height = height.max(self.target_height(*target));
                include_expression(&mut height, source.expression());
                height = height.max(self.body_height(body).saturating_add(1));
                height = height.max(self.body_height(else_body).saturating_add(1));
            }
            StatementKind::Try {
                body,
                handlers,
                else_body,
                finally_body,
            } => {
                height = height.max(self.body_height(body).saturating_add(1));
                for handler in handlers {
                    height = height.max(self.body_height(&handler.body).saturating_add(1));
                }
                height = height.max(self.body_height(else_body).saturating_add(1));
                height = height.max(self.body_height(finally_body).saturating_add(1));
            }
        }
        if height > session.max_syntax_nesting() {
            return Err(nesting_error());
        }
        let id = StatementId(
            u32::try_from(self.statements.len())
                .map_err(|_| Error::internal("statement index overflow"))?,
        );
        session.push_temporary(&mut self.statements, statement)?;
        session.push_temporary(&mut self.statement_heights, height)?;
        Ok(id)
    }
}
