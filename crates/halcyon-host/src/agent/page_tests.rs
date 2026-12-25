use super::*;

/// A program's parts: role, name, whether it shows, text, address, children.
#[derive(Clone)]
struct Part(u32, &'static str, bool, &'static str, Option<&'static str>, Vec<Part>);

struct Fake(Vec<Part>);

impl Tree for Fake {
    type Node = Part;
    fn programs(&self) -> Vec<Part> {
        self.0.clone()
    }
    fn children(&self, n: &Part) -> Vec<Part> {
        n.5.clone()
    }
    fn role(&self, n: &Part) -> u32 {
        n.0
    }
    fn name(&self, n: &Part) -> String {
        n.1.into()
    }
    fn showing(&self, n: &Part) -> bool {
        n.2
    }
    fn text(&self, n: &Part) -> String {
        n.3.into()
    }
    fn address(&self, n: &Part) -> Option<String> {
        n.4.map(Into::into)
    }
}

fn part(role: u32, text: &'static str, parts: Vec<Part>) -> Part {
    Part(role, "", true, text, None, parts)
}

fn browser(title: &'static str, page: Vec<Part>) -> Part {
    let tab = |shows, address, parts| Part(85, "", shows, "", None, vec![Part(role::PAGE, "", shows, "", Some(address), parts)]);
    part(75, "", vec![Part(23, title, true, "", None, vec![tab(false, "about:newtab", vec![]), tab(true, "https://herbs.example/a?b=1", page)])])
}

fn read_all(t: &Fake, title: &str, text: bool) -> Option<Page> {
    read(t, title, text, Instant::now() + Duration::from_secs(20))
}

#[test]
fn the_page_in_front_is_read_with_its_links_in_place_and_without_passwords() {
    let page = vec![
        part(83, "Herbs", vec![]),
        part(73, "Used in \u{fffc} and tea.", vec![part(role::LINK, "kitchens", vec![])]),
        // As Chromium has it: the letters once more as a part.
        part(73, "Plain words", vec![part(role::STATIC, "Plain words", vec![])]),
        part(73, "", vec![part(role::STATIC, "Only a part", vec![])]),
        part(role::PASSWORD, "secret", vec![part(role::STATIC, "secret", vec![])]),
    ];
    let t = Fake(vec![browser("Other", vec![part(73, "wrong", vec![])]), browser("Herbs - Browser", page)]);
    let p = read_all(&t, "Herbs - Browser", true).unwrap();
    assert_eq!((p.address.as_str(), p.text.as_deref()), ("https://herbs.example/a?b=1", Some("Herbs\nUsed in kitchens and tea.\nPlain words\nOnly a part")));
    // For the others only the address.
    assert_eq!(read_all(&t, "Herbs - Browser", false).unwrap().text, None);
    assert_eq!(read_all(&t, "An editor", true), None);
    assert_eq!(read(&t, "Herbs - Browser", true, Instant::now() - Duration::from_secs(1)), None, "it is not waited for");
}

#[test]
fn a_long_page_is_cut() {
    let long: &'static str = Box::leak("word ".repeat(LONGEST).into_boxed_str());
    let text = read_all(&Fake(vec![browser("Long", vec![part(73, long, vec![]), part(73, "end", vec![])])]), "Long", true).unwrap().text.unwrap();
    assert!(text.ends_with("the rest.]") && text.chars().count() < LONGEST + 100);
}

#[test]
fn only_web_addresses_go_out_and_no_names_and_passwords() {
    assert_eq!(public_address("https://me:pw@site.example/a@b?c#d").as_deref(), Some("https://site.example/a@b?c#d"));
    assert_eq!(public_address("http://site.example").as_deref(), Some("http://site.example"));
    for no in ["file:///srv/x.html", "about:config", "chrome://settings", "https://", ""] {
        assert_eq!(public_address(no), None, "{no}");
    }
}

#[test]
fn a_browser_that_has_the_text_only_at_the_second_question() {
    struct Slow(Fake, std::cell::Cell<usize>);
    impl Tree for Slow {
        type Node = Part;
        fn programs(&self) -> Vec<Part> {
            self.0.programs()
        }
        fn children(&self, n: &Part) -> Vec<Part> {
            self.0.children(n)
        }
        fn role(&self, n: &Part) -> u32 {
            self.0.role(n)
        }
        fn name(&self, n: &Part) -> String {
            self.0.name(n)
        }
        fn showing(&self, n: &Part) -> bool {
            self.0.showing(n)
        }
        fn text(&self, n: &Part) -> String {
            self.1.set(self.1.get() + 1);
            if self.1.get() < 3 { String::new() } else { self.0.text(n) }
        }
        fn address(&self, n: &Part) -> Option<String> {
            self.0.address(n)
        }
    }
    let t = Slow(Fake(vec![browser("Two", vec![part(73, "first", vec![]), part(73, "second", vec![])])]), Default::default());
    assert_eq!(read(&t, "Two", true, Instant::now() + Duration::from_secs(20)).unwrap().text.as_deref(), Some("first\nsecond"));
}

/// `HALCYON_PAGE_TITLE=TITLE cargo test -p halcyon-host a_real_page -- --ignored --nocapture`, on a
/// session bus with a browser that shows it.
#[test]
#[ignore]
fn a_real_page() {
    let title = std::env::var("HALCYON_PAGE_TITLE").expect("HALCYON_PAGE_TITLE");
    let began = Instant::now();
    let page = read(&Bus::open().unwrap(), &title, true, began + PATIENCE).expect("a page");
    println!("{} ms\n{}\n{}", began.elapsed().as_millis(), page.address, page.text.unwrap());
}
