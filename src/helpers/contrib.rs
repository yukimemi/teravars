use tera::Tera;

pub(super) fn register(tera: &mut Tera) {
    let _ = tera;

    #[cfg(feature = "date")]
    {
        use tera_contrib::dates;
        tera.register_function("now", dates::now);
        tera.register_filter("date", dates::date);
        tera.register_test("before", dates::is_before);
        tera.register_test("after", dates::is_after);
    }
    #[cfg(feature = "urlencode")]
    {
        use tera_contrib::urlencode;
        tera.register_filter("urlencode", urlencode::urlencode);
        tera.register_filter("urlencode_strict", urlencode::urlencode_strict);
    }
    #[cfg(feature = "regex")]
    {
        use tera_contrib::regex;
        tera.register_filter("striptags", regex::striptags);
        tera.register_filter("spaceless", regex::spaceless);
        tera.register_filter("regex_replace", regex::RegexReplace::default());
        tera.register_test("matching", regex::Matching::default());
    }
    #[cfg(feature = "base64")]
    {
        use tera_contrib::base64;
        tera.register_filter("b64_encode", base64::b64_encode);
        tera.register_filter("b64_decode", base64::b64_decode);
    }
    #[cfg(feature = "json")]
    tera.register_filter("json_encode", tera_contrib::json::json_encode);
    #[cfg(feature = "rand")]
    {
        use tera_contrib::rand;
        tera.register_function("get_random", rand::get_random);
        tera.register_filter("shuffle", rand::shuffle);
    }
    #[cfg(feature = "slug")]
    tera.register_filter("slug", tera_contrib::slug::slug);
    #[cfg(feature = "format")]
    tera.register_filter("format", tera_contrib::format::format);
    #[cfg(feature = "filesize_format")]
    tera.register_filter(
        "filesize_format",
        tera_contrib::filesize_format::filesize_format,
    );
}
