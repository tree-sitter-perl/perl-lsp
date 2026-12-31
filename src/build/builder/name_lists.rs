//! The names a list expression gives, as far as the source fixes them.
//!
//! `cst::string_list` reads what is written out (`qw`, strings, nested
//! lists) and hands every other element here: a variable reads the constant
//! table, `keys %h` and `@{ $h{k} }` read a hash as it was written. That is
//! how an exporter states its lists (`@EXPORT = @{ $EXPORT_TAGS{all} }`,
//! `map { @$_ } values %tags`).

use super::*;
use crate::model::conventions::ImportEntry;
use crate::model::file_analysis::ListOp;

/// How many hash entries a list that is not an export list may read, so a
/// file that lists a large hash again and again stays cheap.
const ENTRY_READS: u32 = 4096;

/// The same for all of a file's export lists together.
const EXPORT_ENTRY_READS: u32 = 1 << 20;

/// How many names a hash may give a list that is not an export list. A loop
/// over them multiplies whatever its body builds from its variable.
const TABLE_NAMES: usize = 256;

/// Lists being read together: what they may still read, and who asks.
struct Reads {
    /// The names each reference read so far gives, by its node, and whether
    /// some of them can't be read. An entry
    /// built from the others, again and again, would else double what the
    /// next one reads.
    held: std::cell::RefCell<std::collections::HashMap<usize, (std::rc::Rc<[KnownText]>, bool)>>,
    entries_left: std::cell::Cell<u32>,
    /// An export list says which names it may hold, so a filtered list
    /// counts whole and its length is no concern.
    exporting: bool,
    /// What an `import` is handed: `use base Foo;` names `Foo`.
    importing: bool,
    /// Whether something read so far gave no names.
    unread: std::cell::Cell<bool>,
}

impl Reads {
    fn any_list() -> Self {
        Self { held: Default::default(), entries_left: std::cell::Cell::new(ENTRY_READS), exporting: false, importing: false, unread: Default::default() }
    }

    fn export_list() -> Self {
        Self { entries_left: std::cell::Cell::new(EXPORT_ENTRY_READS), exporting: true, ..Self::any_list() }
    }

    fn import_list() -> Self {
        Self { importing: true, ..Self::any_list() }
    }

    fn note_unread(&self, unread: bool) {
        self.unread.set(self.unread.get() || unread);
    }

    /// Whether one more entry may be read.
    fn take(&self) -> bool {
        crate::util::ghost_stats::count("names.table_entries_read");
        let left = self.entries_left.get();
        self.entries_left.set(left.saturating_sub(1));
        self.note_unread(left == 0);
        left > 0
    }
}

/// One entry of a hash as written: its keys (several under a loop) and value.
struct TableEntry<'a> {
    keys: Vec<KnownText>,
    value: EntryValue<'a>,
    /// The value where it is a word of a `qw`, which is no node.
    word: Option<KnownText>,
}

#[derive(Clone, Copy)]
pub(super) enum EntryValue<'a> {
    /// The entry is this expression: a list where it is a reference to one.
    Is(Node<'a>),
    /// These join the list the entry refers to (`push @{ $h{k} }, LIST`).
    Gains(Node<'a>),
    /// A key with no value written (`@h{LIST} = ()`).
    Unread,
}

/// A write into a hash the reader above can follow, as written: most hashes
/// are never read as a list of names, so none is folded until one is.
#[derive(Clone, Copy)]
pub(super) enum TableWrite<'a> {
    /// `%h = LIST`.
    Whole(Node<'a>),
    /// `$h{key} = [...]`, `push @{ $h{key} }, LIST`.
    Entry { key: Node<'a>, value: EntryValue<'a> },
    /// `@h{LIST} = ...`.
    Keys(Node<'a>),
}

/// One of the two lists `Exporter` reads names from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportList {
    /// `@EXPORT`: what a bare `use` brings.
    Default,
    /// `@EXPORT_OK`: what may be asked for.
    Optional,
}

/// What a tag of `%EXPORT_TAGS` takes whole, read once the file has run.
pub(super) enum TagTakes {
    /// One of the package's own lists: `all => \@EXPORT_OK`.
    List(ExportList),
    /// Another tag: `':standard' => [':html', ':form']`.
    Tag(String),
}

impl TagTakes {
    /// What an entry in a tag's own list takes, where it is no name.
    fn of_entry(entry: &str) -> Option<Self> {
        match crate::model::conventions::import_entry(entry) {
            ImportEntry::Tag(tag) if tag.eq_ignore_ascii_case("DEFAULT") => Some(Self::List(ExportList::Default)),
            ImportEntry::Tag(tag) => Some(Self::Tag(tag.to_string())),
            _ => None,
        }
    }
}

/// A write to one of the variables `Exporter` reads.
pub(super) enum ExportWrite<'a> {
    List(ExportList, Node<'a>),
    Tags(TableWrite<'a>),
}

impl ExportList {
    /// The list `array` is, however it is qualified.
    pub(super) fn named(array: &str) -> Option<Self> {
        match Builder::export_var_basename(array)? {
            "@EXPORT" => Some(Self::Default),
            "@EXPORT_OK" => Some(Self::Optional),
            _ => None,
        }
    }
}

/// The names an export list gives, as `Exporter` reads them: `&foo` is `foo`,
/// a variable keeps its sigil, and a selector (`:tag`, `!name`) or a list
/// standing for its names is no name.
pub(super) fn as_exported(names: impl IntoIterator<Item = KnownText>) -> Vec<String> {
    let names = names.into_iter().filter(|name| ExportList::named(name).is_none());
    names.filter_map(|name| crate::model::conventions::exported_name(&name).map(str::to_string)).collect()
}

/// A tag's own name: a leading `:` or `-` is how an importer asks for it.
fn tag_name(tag: &str) -> &str {
    tag.trim_start_matches([':', '-'])
}

fn add_missing(members: &mut Vec<String>, names: &[String]) {
    let mut have: std::collections::HashSet<String> = members.iter().cloned().collect();
    members.extend(names.iter().filter(|name| have.insert(name.to_string())).cloned());
}

impl<'a> Builder<'a> {
    /// Strings of a list-ish node, per-word spans included.
    pub(super) fn extract_string_list(&self, node: Node<'a>) -> Vec<(KnownText, Span)> {
        self.names_read(node, &Reads::any_list())
    }

    /// [`Self::extract_string_list`]'s texts alone.
    pub(super) fn known_names(&self, node: Node<'a>) -> Vec<KnownText> {
        self.extract_string_list(node).into_iter().map(|(text, _)| text).collect()
    }

    /// [`Self::known_names`] for a reader that hands no text to a plugin.
    pub(super) fn extract_string_names(&self, node: Node<'a>) -> Vec<String> {
        self.extract_string_list(node).into_iter().map(|(text, _)| text.into()).collect()
    }

    /// The strings a `use` line hands its module's `import`.
    pub(super) fn import_words(&self, node: Node<'a>) -> Vec<(KnownText, Span)> {
        self.names_read(node, &Reads::import_list())
    }

    /// The strings a call or a whole `use` line hands over.
    pub(super) fn argument_words(&self, call: Node<'a>) -> Vec<(KnownText, Span)> {
        crate::cst::argument_list(call).map(|list| self.import_words(list)).unwrap_or_default()
    }

    /// The names an `import` call is handed, or `None` when some of what it is
    /// handed can't be read.
    pub(super) fn import_arguments(&self, node: Node<'a>) -> Option<Vec<(KnownText, Span)>> {
        let (names, unread) = self.names_and_residue(node, &Reads::import_list());
        (!unread).then_some(names)
    }

    fn names_read(&self, node: Node<'a>, reads: &Reads) -> Vec<(KnownText, Span)> {
        self.names_and_residue(node, reads).0
    }

    /// `names_read`, and whether some element could not be read.
    fn names_and_residue(&self, node: Node<'a>, reads: &Reads) -> (Vec<(KnownText, Span)>, bool) {
        let (names, unread) = crate::cst::string_list_with_residue(node, self.source, &mut |item| self.item_names(item, reads));
        reads.note_unread(unread);
        (names, unread)
    }

    /// The strings a list item that is no literal stands for: a constant's, a
    /// variable's, or an operator's over them. Each is spanned by the item
    /// itself, but a word the item reorders by that word.
    pub(super) fn fold_list_item(&self, item: Node<'a>) -> Vec<(KnownText, Span)> {
        self.item_names(item, &Reads::any_list())
    }

    fn item_names(&self, item: Node<'a>, reads: &Reads) -> Vec<(KnownText, Span)> {
        let span = node_to_span(item);
        let whole = |names: Vec<KnownText>| names.into_iter().map(|name| (name, span)).collect();
        let from_table = |names: Vec<KnownText>| whole(if reads.exporting || names.len() <= TABLE_NAMES { names } else { vec![] });
        match item.kind_of() {
            Kind::MapGrepExpression => match (item.child(0).and_then(|k| k.utf8_text(self.source).ok()), item.field(Field::List)) {
                (Some("map"), Some(list)) if self.flattens_its_topic(item) => from_table(self.names_of_lists(list, reads)),
                (Some("grep"), Some(list)) if reads.exporting => self.names_read(list, reads),
                _ => vec![],
            },
            Kind::InterpolatedStringLiteral => {
                let span = crate::cst::string_content_span(item);
                self.enumerate_string_values(item).into_iter().map(|text| (text, span)).collect()
            }
            Kind::SortExpression => item.field(Field::List).map(|list| self.names_read(list, reads)).unwrap_or_default(),
            Kind::Array if crate::cst::deref_operand(item).is_some() => {
                let held = crate::cst::deref_operand_expr(item);
                from_table(held.map(|held| self.names_held(held, reads)).unwrap_or_default())
            }
            Kind::Bareword | Kind::AutoquotedBareword | Kind::Array => {
                let Ok(text) = item.utf8_text(self.source) else { return vec![] };
                let values = self.resolve_constant_strings(text, item).unwrap_or_default();
                // An export list is taken as it stands once its file has
                // run (`close_export_tags`), or is another module's.
                if values.is_empty() && reads.exporting && ExportList::named(text).is_some() {
                    return KnownText::array_name(item, self.source).map(|name| (name, span)).into_iter().collect();
                }
                // A word no constant stands behind is the string it spells.
                if values.is_empty() && reads.importing && item.is(Kind::Bareword) {
                    return KnownText::word(item, self.source).map(|word| (word, span)).into_iter().collect();
                }
                whole(values)
            }
            _ => match self.list_op_call(item) {
                Some((ListOp::Sort, list)) => self.names_read(list, reads),
                Some((ListOp::Reverse, list)) => self.names_read(list, reads).into_iter().rev().collect(),
                Some((ListOp::Keys, hash)) => from_table(self.table_entries(hash, reads).into_iter().flat_map(|e| e.keys).collect()),
                Some((ListOp::Values, hash)) => {
                    from_table(self.table_entries(hash, reads).into_iter().flat_map(|e| self.strings_of_entry(e)).collect())
                }
                _ => vec![],
            },
        }
    }

    /// The strings a hash entry's own value can be.
    fn strings_of_entry(&self, entry: TableEntry<'a>) -> Vec<KnownText> {
        match entry.value {
            EntryValue::Is(node) if node.is(Kind::AutoquotedBareword) => self.extract_node_string(node).into_iter().collect(),
            EntryValue::Is(node) => self.enumerate_string_values(node),
            EntryValue::Gains(_) | EntryValue::Unread => entry.word.into_iter().collect(),
        }
    }

    /// Whether `map` gives each element's own list: `map { @$_ } LIST`.
    fn flattens_its_topic(&self, map: Node<'a>) -> bool {
        let Some(callback) = map.field(Field::Callback) else { return false };
        let body = if callback.is(Kind::Block) {
            let mut statements = callback.elements();
            let only = statements.next().filter(|_| statements.next().is_none());
            only.and_then(|s| s.elements().next())
        } else {
            Some(callback)
        };
        body.filter(|b| b.is(Kind::Array))
            .and_then(crate::cst::deref_operand_expr)
            .and_then(|topic| topic.utf8_text(self.source).ok())
            == Some("$_")
    }

    /// The names in every list `node`'s elements refer to (`values %h`,
    /// `\@a, [qw(b)]`).
    fn names_of_lists(&self, node: Node<'a>, reads: &Reads) -> Vec<KnownText> {
        crate::cst::list_elements_or_self(node)
            .into_iter()
            .flat_map(|item| {
                match self.list_op_call(item) {
                    Some((ListOp::Values, hash)) => self
                        .table_entries(hash, reads)
                        .into_iter()
                        .flat_map(|e| self.names_of_entry(e.value, reads))
                        .collect(),
                    _ => self.names_held(item, reads),
                }
            })
            .collect()
    }

    /// The names in the array `reference` refers to.
    fn names_held(&self, reference: Node<'a>, reads: &Reads) -> Vec<KnownText> {
        let names = |node| self.names_read(node, reads).into_iter().map(|(name, _)| name).collect();
        match reference.kind_of() {
            Kind::AnonymousArrayExpression => names(reference),
            Kind::RefgenExpression if crate::cst::refgen_operand(reference) == Some(crate::cst::RefgenOperand::Array) => {
                reference.elements().next().map(names).unwrap_or_default()
            }
            Kind::HashElementExpression => {
                let (Some(hash), Some(key)) = (reference.field(Field::Hash), reference.field(Field::Key)) else { return vec![] };
                let keys = self.table_keys(key);
                self.table_entries(hash, reads)
                    .into_iter()
                    .filter(|e| e.keys.iter().any(|k| keys.contains(k)))
                    .flat_map(|e| self.names_of_entry(e.value, reads))
                    .collect()
            }
            _ => {
                reads.note_unread(true);
                vec![]
            }
        }
    }

    fn names_of_entry(&self, value: EntryValue<'a>, reads: &Reads) -> Vec<KnownText> {
        let (EntryValue::Is(node) | EntryValue::Gains(node)) = value else { return vec![] };
        if let Some((names, unread)) = reads.held.borrow().get(&node.id()) {
            reads.note_unread(*unread);
            return names.to_vec();
        }
        let before = reads.unread.replace(false);
        let mut seen = std::collections::HashSet::new();
        let names: Vec<KnownText> = self.names_written(value, reads).into_iter().filter(|name| seen.insert(name.clone())).collect();
        reads.held.borrow_mut().insert(node.id(), (names.as_slice().into(), reads.unread.get()));
        reads.note_unread(before);
        names
    }

    fn names_written(&self, value: EntryValue<'a>, reads: &Reads) -> Vec<KnownText> {
        match value {
            EntryValue::Is(reference) => self.names_held(reference, reads),
            EntryValue::Gains(list) => self.names_read(list, reads).into_iter().map(|(name, _)| name).collect(),
            EntryValue::Unread => vec![],
        }
    }

    /// What `node` spells as a hash key.
    fn table_keys(&self, node: Node<'a>) -> Vec<KnownText> {
        match node.kind_of() {
            Kind::AutoquotedBareword | Kind::Bareword => KnownText::word(node, self.source).into_iter().collect(),
            Kind::Scalar => node.utf8_text(self.source).ok().and_then(|t| self.resolve_constant_strings(t, node)).unwrap_or_default(),
            _ => crate::cst::string_value(node, self.source).map(|(key, _)| key).into_iter().collect(),
        }
    }

    /// What the hash at `hash` is written under: `%h`, or the `$h` of `%$h`.
    fn table_name(&self, hash: Node<'a>) -> Option<String> {
        if crate::cst::deref_operand(hash).is_some() {
            let holder = crate::cst::deref_operand_expr(hash).filter(|h| h.is(Kind::Scalar))?;
            return holder.utf8_text(self.source).ok().map(str::to_string);
        }
        let name = crate::cst::varname_child(hash)?.utf8_text(self.source).ok()?;
        Some(format!("%{name}"))
    }

    /// The entries of the hash a read at `hash` sees (`%h`, or the `$h` of
    /// `$h{k}`): the last whole write and every edit after it.
    fn table_entries(&self, hash: Node<'a>, reads: &Reads) -> Vec<TableEntry<'a>> {
        let Some(name) = self.table_name(hash) else { return vec![] };
        let mut out = Vec::new();
        for write in self.table_writes(&name, hash) {
            if !reads.take() {
                break;
            }
            match write {
                TableWrite::Whole(list) => self.written_entries(list, reads, &mut out),
                TableWrite::Entry { key, value } => out.push(TableEntry { keys: self.table_keys(key), value, word: None }),
                TableWrite::Keys(list) => out.push(TableEntry {
                    keys: self.names_read(list, reads).into_iter().map(|(name, _)| name).collect(),
                    value: EntryValue::Unread,
                    word: None,
                }),
            }
        }
        out
    }

    /// What a write to `%EXPORT_TAGS` adds: each tag's names, exported like
    /// `@EXPORT_OK`'s. A tag that takes one of the package's own lists
    /// (`all => \\@EXPORT_OK`) gets it as it stands once the file has run.
    fn fold_export_tags_write(&mut self, write: TableWrite<'a>, reads: &Reads) {
        let mut entries = Vec::new();
        match write {
            TableWrite::Whole(list) => self.written_entries(list, reads, &mut entries),
            TableWrite::Entry { key, value } => entries.push(TableEntry { keys: self.table_keys(key), value, word: None }),
            TableWrite::Keys(_) => {}
        }
        for entry in entries {
            let members = self.names_of_entry(entry.value, reads);
            let lists = self.own_export_lists(entry.value);
            if let EntryValue::Is(node) | EntryValue::Gains(node) = entry.value {
                self.record_export_member_sites(node);
            }
            reads.note_unread(entry.keys.is_empty());
            for tag in entry.keys {
                self.add_tag(&tag, &members);
                let tag = tag_name(&tag);
                self.export_tag_takes.extend(lists.iter().map(|list| (tag.to_string(), TagTakes::List(*list))));
            }
            let names = as_exported(members);
            self.mark_exported(&names);
            self.record_runtime_exports(names);
        }
    }

    /// `tag` brings `members`: names, and other tags.
    pub(super) fn add_tag(&mut self, tag: &str, members: &[KnownText]) {
        let tag = tag_name(tag);
        if tag.is_empty() {
            return;
        }
        self.export_tags.entry(tag.to_string()).or_default().extend(as_exported(members.iter().cloned()));
        let takes = members.iter().filter_map(|member| TagTakes::of_entry(member));
        self.export_tag_takes.extend(takes.map(|takes| (tag.to_string(), takes)));
    }

    /// The package exports the subs of these names.
    pub(super) fn mark_exported(&mut self, names: &[String]) {
        let package = self.current_package.clone();
        self.exported_subs.extend(names.iter().map(|name| (package.clone(), name.clone())));
    }

    /// The package's own export lists named in a tag's value.
    fn own_export_lists(&self, value: EntryValue<'a>) -> Vec<ExportList> {
        let (EntryValue::Is(node) | EntryValue::Gains(node)) = value else { return vec![] };
        crate::cst::list_elements_or_self(node)
            .into_iter()
            .flat_map(|n| match n.kind_of() {
                Kind::AnonymousArrayExpression => n.elements().flat_map(crate::cst::list_elements_or_self).collect(),
                Kind::RefgenExpression => n.elements().collect(),
                _ => vec![n],
            })
            .filter(|n| n.is(Kind::Array))
            .filter_map(|n| ExportList::named(n.utf8_text(self.source).ok()?))
            .collect()
    }

    /// Read the export lists once the whole file has been walked, all of them
    /// together: they are mostly built from one another.
    pub(super) fn fold_export_writes(&mut self) {
        let reads = Reads::export_list();
        let last = self.current_package.take();
        for (package, write) in std::mem::take(&mut self.export_writes) {
            self.current_package = package;
            reads.unread.set(false);
            match write {
                ExportWrite::List(to, list) => {
                    self.add_exports(to, list, &reads);
                    match to {
                        ExportList::Default => self.unread_exports.default |= reads.unread.get(),
                        ExportList::Optional => self.unread_exports.optional |= reads.unread.get(),
                    }
                }
                ExportWrite::Tags(write) => {
                    self.fold_export_tags_write(write, &reads);
                    self.unread_exports.tags |= reads.unread.get();
                }
            }
        }
        self.current_package = last;
        self.close_export_tags();
    }

    /// `LIST` joins an export list: `@EXPORT = LIST`, `push @EXPORT_OK, LIST`.
    pub(super) fn note_export_write(&mut self, write: ExportWrite<'a>) {
        self.export_writes.push((self.current_package.clone(), write));
    }

    /// Give each tag the final value of the lists and the tags it takes.
    fn close_export_tags(&mut self) {
        let mut tags: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        for (tag, takes) in std::mem::take(&mut self.export_tag_takes) {
            let names = match takes {
                TagTakes::Tag(taken) => {
                    tags.entry(tag).or_default().push(taken);
                    continue;
                }
                TagTakes::List(ExportList::Default) => &self.export,
                TagTakes::List(ExportList::Optional) => &self.export_ok,
            };
            add_missing(self.export_tags.entry(tag).or_default(), names);
        }
        // Each reads what the others list themselves, so a circle of tags ends.
        let taken: Vec<(String, Vec<String>)> = tags
            .keys()
            .map(|tag| {
                let mut seen: std::collections::HashSet<&String> = [tag].into();
                let mut open: Vec<&String> = vec![tag];
                let mut names = Vec::new();
                while let Some(at) = open.pop() {
                    for further in tags.get(at).into_iter().flatten().filter(|t| seen.insert(t)) {
                        names.extend(self.export_tags.get(further).into_iter().flatten().cloned());
                        open.push(further);
                    }
                }
                (tag.clone(), names)
            })
            .collect();
        for (tag, names) in taken {
            add_missing(self.export_tags.entry(tag).or_default(), &names);
        }
    }

    /// A union: names an exporter's own setup call registered stay.
    fn add_exports(&mut self, to: ExportList, list: Node<'a>, reads: &Reads) {
        let names = as_exported(self.names_read(list, reads).into_iter().map(|(name, _)| name));
        self.mark_exported(&names);
        self.record_export_member_sites(list);
        // `@EXPORT = ('own', @Other::EXPORT)` re-exports what `Other` does.
        self.record_static_splice_reexports(list);
        let target = match to {
            ExportList::Default => &mut self.export,
            ExportList::Optional => &mut self.export_ok,
        };
        let mut held: std::collections::HashSet<String> = target.iter().cloned().collect();
        for name in names {
            if held.insert(name.clone()) {
                target.push(name);
            }
        }
    }

    fn written_entries(&self, list: Node<'a>, reads: &Reads, out: &mut Vec<TableEntry<'a>>) {
        let body = if list.is(Kind::AnonymousHashExpression) { crate::cst::literal_body(list) } else { list };
        let items: Vec<_> = match body.is(Kind::AnonymousHashExpression) {
            true => body.elements().collect(),
            false => crate::cst::list_elements_or_self(body),
        };
        let mut items = items.into_iter();
        while let Some(item) = items.next() {
            if item.is(Kind::QuotedWordList) {
                let words = crate::cst::string_list(item, self.source, &mut |_| vec![]);
                let mut words = words.into_iter().map(|(word, _)| word);
                while let Some(key) = words.next() {
                    out.push(TableEntry { keys: vec![key], value: EntryValue::Unread, word: words.next() });
                }
                continue;
            }
            if item.is(Kind::Hash) {
                out.extend(self.table_entries(item, reads));
                continue;
            }
            let keys = self.table_keys(item);
            // Something that gives any number of pairs (a `map`, a call):
            // the pairs after it still start with a key.
            if keys.is_empty() && !item.is(Kind::Scalar) && crate::cst::literal_shape(item).is_none() {
                reads.note_unread(true);
                continue;
            }
            out.push(TableEntry { keys, value: items.next().map_or(EntryValue::Unread, EntryValue::Is), word: None });
        }
    }

    /// Keep what `write` does to a hash: `%h = LIST`, `$h{k} = [...]`,
    /// `$h = {...}`, `@h{LIST} = ...`. `left` is its target.
    pub(super) fn note_table_write(&mut self, left: Node<'a>, write: Node<'a>, rhs: Node<'a>) {
        let target = if left.is(Kind::VariableDeclaration) { left.field(Field::Variable).unwrap_or(left) } else { left };
        let (hash, edit) = match target.kind_of() {
            Kind::Hash => (Some(target), TableWrite::Whole(rhs)),
            Kind::Scalar if rhs.is(Kind::AnonymousHashExpression) => {
                let Ok(name) = target.utf8_text(self.source) else { return };
                return self.write_table(name, write, TableWrite::Whole(rhs));
            }
            Kind::HashElementExpression => {
                let Some(key) = target.field(Field::Key) else { return };
                if !matches!(rhs.kind_of(), Kind::AnonymousArrayExpression | Kind::RefgenExpression) {
                    return;
                }
                (target.field(Field::Hash), TableWrite::Entry { key, value: EntryValue::Is(rhs) })
            }
            Kind::SliceExpression => {
                let hash = target.field(Field::Hash);
                let Some(keys) = target.elements().find(|e| Some(e.id()) != hash.map(|h| h.id())) else { return };
                (hash, TableWrite::Keys(keys))
            }
            _ => return,
        };
        self.note_table_edit(hash, write, edit);
    }

    /// `push @{ $h{k} }, LIST`: the pushed list joins the entry.
    pub(super) fn note_table_push(&mut self, target: Node<'a>, write: Node<'a>, pushed: &[Node<'a>]) {
        let Some(entry) = crate::cst::deref_operand_expr(target).filter(|e| e.is(Kind::HashElementExpression)) else { return };
        let Some(key) = entry.field(Field::Key) else { return };
        for value in pushed {
            self.note_table_edit(entry.field(Field::Hash), write, TableWrite::Entry { key, value: EntryValue::Gains(*value) });
        }
    }

    fn note_table_edit(&mut self, hash: Option<Node<'a>>, write: Node<'a>, edit: TableWrite<'a>) {
        let Some(hash) = hash.filter(|h| crate::cst::deref_operand(*h).is_none()) else { return };
        let Some(name) = crate::cst::varname_child(hash).and_then(|v| v.utf8_text(self.source).ok()) else { return };
        let name = format!("%{name}");
        self.write_table(&name, write, edit);
        if Self::export_var_basename(&name) == Some("%EXPORT_TAGS") {
            self.note_export_write(ExportWrite::Tags(edit));
        }
    }
}
