use std::{
    fs,
    path::{Path, PathBuf},
};

use clap::Parser as _;
use tree_sitter::{Node, Parser, Query, QueryCursor, StreamingIterator, Tree};
use tree_sitter_rust::LANGUAGE;

#[derive(clap::Parser, Debug)]
struct Cli {
    /// Files to check for references
    ref_files: Vec<PathBuf>,
}

fn main() {
    let args = Cli::parse();
    println!("args: {:?}", args);

    let mut parser = Parser::new();
    parser
        .set_language(&LANGUAGE.into())
        .expect("Cant load lang");

    let files = ["main", "mod1", "mod2"].map(|filename| {
        let contents = fs::read_to_string(format!(
            "/home/adam/projects/rust/refactor/data/test_project/src/{filename}.rs"
        ))
        .unwrap();
        let tree = parser.parse(&contents, None).expect("Failed to parse file");
        (contents, tree)
    });

    for (file, tree) in &files {
        println!("{}", file);
        print_tree(&tree, &file);
        println!("-------------------------------");
    }

    let src_file = "mod1";
    let dst_file = "mod2";
    let target_item = "Hello";

    let struct_nodes = query_struct(&files[1].1, &files[1].0, target_item);
    println!("{:?}", struct_nodes);
    let impl_node = query_impl(&files[1].1, &files[1].0, target_item);
    println!("{:?}", impl_node);
    let use_nodes = query_imports(&files[1].1, &files[1].0);
    println!("{:?}", use_nodes);

    let nodes = [struct_nodes, vec![impl_node]].concat();
    let (new_src, new_dst) = move_nodes(&nodes, &files[1].0, &files[2].0);
    println!("{}", new_src);
    println!("-------------------------------");
    println!("{}", new_dst);

    let src_file_import = ["crate", src_file, target_item];
    let dst_file_import = ["crate", dst_file, target_item];
    let new_main = update_ref(&files[0].1, &files[0].0, &src_file_import, &dst_file_import);
    println!("{}", new_main);
}

/// Update the import statements for a file
/// source_use: The full path to where the moved item was before. Eg. crate::mod1::mod2::MyStruct;
/// dst_use: The full path to where the moved item has gone.
fn update_ref(tree: &Tree, contents: &str, source_use: &[&str], dest_use: &[&str]) -> String {
    // 1) Identify import statements in the file
    let (_, full_imports) = query_imports(tree, contents);

    // 2) Identify which import needs to be removed
    let target_item = source_use.last().unwrap();
    let import = full_imports
        .iter()
        .find(|import| {
            let last = import.last().unwrap();

            if let ImportPart::Identifier(node) = last {
                &contents[node.start_byte()..node.end_byte()] == *target_item
            } else {
                false
            }
        })
        .expect("Couldn't find import to remove");

    let ImportPart::Identifier(remove_node) = import.last().unwrap() else {
        unreachable!()
    };

    let new_import = dest_use.join("::");

    // Remove import by replacing item with "{}", clippy will handle cleanup
    [
        &format!("use {};", new_import),
        &contents[0..remove_node.start_byte()],
        "{}",
        &contents[remove_node.end_byte()..],
    ]
    .concat()
}

#[derive(Debug, Clone)]
enum ImportPart<'a> {
    // Leaves
    Crate(Node<'a>),
    Super(Node<'a>),
    Identifier(Node<'a>),
    Self_(Node<'a>),
    Wildcard(Node<'a>),
    // 1:N
    Many(Vec<ImportPart<'a>>),
    // 1:1 flattened
    Chain(Vec<ImportPart<'a>>),
}

/// Build a structured representation of the import statement
fn import_tree<'a>(node: Node<'a>) -> Option<ImportPart<'a>> {
    let part = match node.kind() {
        "use_declaration" => {
            let mut cursor = node.walk();
            let x = node
                .children(&mut cursor)
                .filter_map(|c| import_tree(c))
                .next()
                .unwrap();
            x
        }
        "use_list" => {
            let mut cursor = node.walk();
            let x = node
                .children(&mut cursor)
                .filter_map(|c| import_tree(c))
                .collect::<Vec<_>>();
            ImportPart::Many(x)
        }
        "scoped_identifier" | "scoped_use_list" => {
            // First part is root
            // 2nd part is leaf
            let mut cursor = node.walk();
            let x = node
                .children(&mut cursor)
                .filter_map(|c| import_tree(c))
                .collect::<Vec<_>>();
            assert_eq!(x.len(), 2);

            let parts = if let ImportPart::Chain(parts) = &x[0] {
                // Flatten root
                let mut parts = parts.clone();
                parts.push(x[1].clone());
                parts
            } else {
                x
            };

            ImportPart::Chain(parts)
        }
        // Leaf nodes
        "identifier" => ImportPart::Identifier(node),
        "crate" => ImportPart::Crate(node),
        "super" => ImportPart::Super(node),
        "self" => ImportPart::Self_(node),
        "use_wildcard" => ImportPart::Wildcard(node),
        _ => return None,
    };

    Some(part)
}

/// Trace full paths as individual imports
/// Always returns [Chain([Leaf])]
fn debobulate_tree<'a>(root: &ImportPart<'a>, stack: &[ImportPart<'a>]) -> Vec<ImportPart<'a>> {
    use ImportPart::*;
    match root {
        Many(leaves) => leaves
            .iter()
            .flat_map(|leaf| debobulate_tree(leaf, stack))
            .collect(),
        Chain(parts) => {
            // Combine stack with start of chain
            let a = &parts[..parts.len() - 1];
            let stack = [stack, a].concat();

            let leaf = parts.last().unwrap();

            debobulate_tree(leaf, &stack)
        }
        _ => vec![Chain([stack, std::slice::from_ref(root)].concat())],
    }
}

/// Print a debobulated import
fn fmt_chain(parts: &[ImportPart], contents: &str) -> String {
    use ImportPart::*;
    parts
        .iter()
        .map(|part| {
            let node = match part {
                Crate(node) => node,
                Super(node) => node,
                Identifier(node) => node,
                Self_(node) => node,
                Wildcard(node) => node,
                _ => unreachable!(),
            };

            &contents[node.start_byte()..node.end_byte()]
        })
        .collect::<Vec<_>>()
        .join("::")
}

fn move_nodes(nodes: &[Node], source: &str, dst: &str) -> (String, String) {
    let mut boundaries = vec![0];
    for node in nodes {
        boundaries.push(node.start_byte());
        boundaries.push(node.end_byte());
    }
    boundaries.push(source.len());

    let new_src = boundaries
        .windows(2)
        .step_by(2)
        .map(|range| &source[range[0]..range[1]])
        .collect::<Vec<_>>()
        .concat();

    let remove = boundaries
        .windows(2)
        .skip(1)
        .step_by(2)
        .map(|range| &source[range[0]..range[1]]);

    let new_dst = std::iter::once(dst)
        .chain(remove)
        .collect::<Vec<_>>()
        .concat();

    (new_src, new_dst)
}

/// Queries for a struct and any associated doc comments / derives
fn query_struct<'a>(tree: &'a Tree, contents: &str, struct_name: &str) -> Vec<Node<'a>> {
    let struct_query = format!(
        "(struct_item (type_identifier) @struct_name (#eq? @struct_name \"{}\")) @struct",
        struct_name
    );

    let query = Query::new(&LANGUAGE.into(), &struct_query).expect("Invalid query");
    let mut query_cursor = QueryCursor::new();
    let mut matches = query_cursor.matches(&query, tree.root_node(), contents.as_bytes());

    // Capture struct node
    let node = matches
        .next()
        .expect("No match found")
        .captures
        .iter()
        .find(|capture| capture.index == query.capture_index_for_name("struct").unwrap())
        .expect("No struct found")
        .node;

    // Walk backwards to capture doc comments / attributes
    let mut nodes = vec![node];
    let successors = std::iter::successors(node.prev_sibling(), |node: &Node| node.prev_sibling())
        .take_while(|node| ["line_comment", "attribute_item"].contains(&node.kind()));
    nodes.extend(successors);

    nodes.reverse();

    nodes
}

fn query_impl<'a>(tree: &'a Tree, contents: &str, struct_name: &str) -> Node<'a> {
    let impl_query = format!(
        "(impl_item (type_identifier) @struct_name (#eq? @struct_name \"{}\")) @impl",
        struct_name
    );
    let query = Query::new(&LANGUAGE.into(), &impl_query).expect("Invalid query");
    let mut query_cursor = QueryCursor::new();
    let mut matches = query_cursor.matches(&query, tree.root_node(), contents.as_bytes());

    matches
        .next()
        .expect("No match found")
        .captures
        .iter()
        .find(|capture| capture.node.kind() == "impl_item")
        .expect("No match found")
        .node
}

/// Query for a structured representation of all imports in the file
fn query_imports<'a>(
    tree: &'a Tree,
    contents: &str,
) -> (Vec<ImportPart<'a>>, Vec<Vec<ImportPart<'a>>>) {
    let use_query = "(use_declaration) @import";
    let query = Query::new(&LANGUAGE.into(), use_query).expect("Invalid query");
    let mut query_cursor = QueryCursor::new();
    let matches = query_cursor.matches(&query, tree.root_node(), contents.as_bytes());

    let mut use_trees = vec![];
    let mut full_paths = vec![];
    matches.for_each(|m| {
        let node = m.captures.first().expect("No match found").node;

        let imports = import_tree(node).unwrap();
        let debobed = debobulate_tree(&imports, &[])
            .into_iter()
            // Unwrap chains
            .map(|import| {
                let ImportPart::Chain(parts) = import else {
                    unreachable!();
                };
                parts
            })
            .collect::<Vec<_>>();

        use_trees.push(imports);
        full_paths.extend_from_slice(&debobed);
    });

    (use_trees, full_paths)
}

fn print_tree(tree: &Tree, contents: &str) {
    let mut cursor = tree.walk();
    let mut indent = 0;

    loop {
        for _ in 0..indent {
            print!("  ");
        }
        let node = cursor.node();
        println!(
            "{:?} {:?}",
            node,
            &contents[node.start_byte()..node.end_byte()]
        );

        if !({
            // Down
            let moved = cursor.goto_first_child();
            if moved {
                indent += 1;
            }
            moved
        } || {
            // Side
            cursor.goto_next_sibling()
        } || {
            // Go back up the tree until we get a sibling
            loop {
                if !cursor.goto_parent() {
                    break false;
                }
                indent -= 1;

                if cursor.goto_next_sibling() {
                    break true;
                }
            }
        }) {
            break;
        }
    }
}
