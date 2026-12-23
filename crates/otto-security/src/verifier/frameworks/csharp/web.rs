//! Web response, redirect, template engine (SSTI), and dynamic script/code evaluation
//! sink matchers for C# / .NET.

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{
    arg_text_contains, hit, is_ctor_of, is_response_receiver, is_result_helper_receiver,
    last_segment, lower_contains_any, type_or_recv_is,
};

const RULE_XSS: &str = "otto.verifier.csharp.xss";
const RULE_REDIRECT: &str = "otto.verifier.csharp.open-redirect";
const RULE_PATH: &str = "otto.verifier.csharp.path-traversal";
const RULE_CODE: &str = "otto.verifier.csharp.code-injection";

/// Web Forms controls whose `Text` / `Caption` goes into the page as it is. `name` is lower case.
pub(crate) fn is_unencoded_control(ty: &str, name: &str) -> bool {
    matches!(
        ty,
        "Label"
            | "Literal"
            | "HyperLink"
            | "LinkButton"
            | "Table"
            | "Calendar"
            | "TableCell"
            | "CheckBox"
            | "RadioButton"
            | "LiteralControl"
    ) || (ty.is_empty() && (name.starts_with("lbl") || name.starts_with("lit")))
}

/// Matches ASP.NET Core, WebForms, Razor/Blazor, Nancy, Carter, FastEndpoints, ServiceStack,
/// OpenRasta, Giraffe/Suave, Playwright/PuppeteerSharp, template engines, and script eval sinks.
pub(super) fn match_cs_web(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_cs_web_response(func_txt, m, recv, recv_type, args, raw_args)
        .or_else(|| match_cs_templates_eval(func_txt, m, recv, recv_type, args, raw_args))
}

fn match_cs_web_response(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let html_types = ["text/html", "application/xhtml", "mediatypenames.text.html"];
    let seg = last_segment(recv);
    match m {
        // `LocalRedirect*` rejects non-local URLs; `RedirectToAction`/`RedirectToPage` are routed.
        "LocalRedirect"
        | "LocalRedirectPermanent"
        | "RedirectToAction"
        | "RedirectToPage"
        | "RedirectToRoute" => return None,
        "Redirect"
        | "RedirectPermanent"
        | "RedirectPreserveMethod"
        | "RedirectPermanentPreserveMethod"
            if is_result_helper_receiver(recv)
                || is_response_receiver(recv)
                || seg == "HttpResult" =>
        {
            return hit(
                "CWE-601",
                RULE_REDIRECT,
                "Tainted URL reaches an HTTP redirect.",
                SinkArgScope::Index(0),
            );
        }
        "AsRedirect" => {
            return hit(
                "CWE-601",
                RULE_REDIRECT,
                "Tainted URL reaches Nancy Response.AsRedirect.",
                SinkArgScope::Index(0),
            );
        }
        "AsFile" if is_response_receiver(recv) => {
            return hit(
                "CWE-22",
                RULE_PATH,
                "Tainted path reaches Nancy Response.AsFile.",
                SinkArgScope::Index(0),
            );
        }
        "SendRedirectAsync" if is_result_helper_receiver(recv) => {
            return hit(
                "CWE-601",
                RULE_REDIRECT,
                "Tainted URL reaches FastEndpoints SendRedirectAsync.",
                SinkArgScope::Index(0),
            );
        }
        "redirectTo" => {
            return hit(
                "CWE-601",
                RULE_REDIRECT,
                "Tainted URL reaches Giraffe/Suave redirectTo.",
                SinkArgScope::Last,
            );
        }
        "htmlString" => {
            return hit(
                "CWE-79",
                RULE_XSS,
                "Tainted HTML reaches Giraffe/Suave htmlString.",
                SinkArgScope::Index(0),
            );
        }
        "NavigateTo"
            if type_or_recv_is(recv_type, recv, &["NavigationManager"])
                || lower_contains_any(recv, &["navigation", "navmanager"]) =>
        {
            return hit(
                "CWE-601",
                RULE_REDIRECT,
                "Tainted URL reaches Blazor NavigationManager.NavigateTo.",
                SinkArgScope::Index(0),
            );
        }
        "InvokeVoidAsync" | "InvokeAsync"
            if (type_or_recv_is(recv_type, recv, &["IJSRuntime", "JSRuntime"])
                || lower_contains_any(seg, &["jsruntime", "js"]))
                && arg_text_contains(args, raw_args, 0, &["\"eval\"", "\"function\""]) =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted script reaches Blazor IJSRuntime eval invocation.",
                SinkArgScope::Index(1),
            );
        }
        // `Response.AddHeader("Location", url)`, `Response.Headers.Append("Location", url)`.
        "AddHeader"
        | "AppendHeader"
        | "Add"
        | "Append"
        | "Set"
        | "SetCommaSeparatedValues"
        | "AppendCommaSeparatedValues"
            if (is_response_receiver(recv) || seg == "Headers")
                && raw_args.first().is_some_and(|k| {
                    k.trim().trim_matches('"').eq_ignore_ascii_case("location")
                }) =>
        {
            return hit(
                "CWE-601",
                RULE_REDIRECT,
                "Tainted URL is sent in a Location header.",
                SinkArgScope::Index(1),
            );
        }
        // Runs any page of the site without the checks of its URL.
        "Transfer" | "TransferRequest" if seg == "Server" => {
            return hit(
                "CWE-601",
                RULE_REDIRECT,
                "Tainted URL reaches Server.Transfer.",
                SinkArgScope::Index(0),
            );
        }
        "CompileAssemblyFromSource" => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted source code is compiled.",
                SinkArgScope::All,
            );
        }
        "Raw"
            if seg.eq_ignore_ascii_case("html")
                || recv.ends_with("HtmlHelper")
                || recv_type.is_some_and(|t| t.ends_with("HtmlHelper")) =>
        {
            return hit(
                "CWE-79",
                RULE_XSS,
                "Tainted value rendered unencoded via Razor Html.Raw.",
                SinkArgScope::Index(0),
            );
        }
        "AsHtml" if seg == "HttpResult" => {
            return hit(
                "CWE-79",
                RULE_XSS,
                "Tainted value returned raw via ServiceStack HttpResult.AsHtml.",
                SinkArgScope::Index(0),
            );
        }
        "Content" | "Text"
            if is_result_helper_receiver(recv)
                && arg_text_contains(args, raw_args, 1, &html_types) =>
        {
            return hit(
                "CWE-79",
                RULE_XSS,
                "Tainted value returned as text/html content.",
                SinkArgScope::Index(0),
            );
        }
        "Write" | "WriteAsync"
            if is_response_receiver(recv) || recv.ends_with("Response.Output") =>
        {
            return hit(
                "CWE-79",
                RULE_XSS,
                "Tainted value written raw to the HTTP response.",
                SinkArgScope::All,
            );
        }
        "SetContentAsync"
            if type_or_recv_is(recv_type, recv, &["IPage", "Page", "IFrame", "Frame"])
                || lower_contains_any(seg, &["page", "frame"]) =>
        {
            return hit(
                "CWE-79",
                RULE_XSS,
                "Tainted HTML rendered via Playwright/PuppeteerSharp SetContentAsync.",
                SinkArgScope::Index(0),
            );
        }
        "WriteFile" | "TransmitFile" if is_response_receiver(recv) => {
            return hit(
                "CWE-22",
                RULE_PATH,
                "Tainted path reaches HTTP response file transmission.",
                SinkArgScope::Index(0),
            );
        }
        "SendFileAsync" if is_response_receiver(recv) || is_result_helper_receiver(recv) => {
            return hit(
                "CWE-22",
                RULE_PATH,
                "Tainted path reaches ASP.NET Core / FastEndpoints SendFileAsync.",
                SinkArgScope::Index(0),
            );
        }
        "PhysicalFile" if is_result_helper_receiver(recv) => {
            return hit(
                "CWE-22",
                RULE_PATH,
                "Tainted path reaches PhysicalFile result.",
                SinkArgScope::Index(0),
            );
        }
        "MapPath" if matches!(seg, "Server" | "HostingEnvironment") => {
            return hit(
                "CWE-22",
                RULE_PATH,
                "Tainted path reaches Server.MapPath.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }
    if is_ctor_of(
        func_txt,
        m,
        &["HtmlString", "MvcHtmlString", "MarkupString"],
    ) {
        return hit(
            "CWE-79",
            RULE_XSS,
            "Tainted value wrapped as trusted HtmlString/MarkupString.",
            SinkArgScope::Index(0),
        );
    }
    if is_ctor_of(func_txt, m, &["RedirectResult"])
        || (is_ctor_of(func_txt, m, &["SeeOther", "MovedPermanently"])
            && func_txt.contains("OperationResult"))
    {
        return hit(
            "CWE-601",
            RULE_REDIRECT,
            "Tainted URL reaches RedirectResult/OpenRasta OperationResult.",
            SinkArgScope::Index(0),
        );
    }
    if is_ctor_of(func_txt, m, &["PhysicalFileResult"]) {
        return hit(
            "CWE-22",
            RULE_PATH,
            "Tainted path reaches PhysicalFileResult.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// Template engines (RazorEngine, RazorLight, Scriban, Fluid, DotLiquid, Handlebars.Net, Stubble)
/// and script/expression evaluators (Roslyn CSharpScript, Jint, ClearScript, NLua, DynamicExpresso,
/// System.Linq.Dynamic.Core, NCalc, Playwright/PuppeteerSharp).
fn match_cs_templates_eval(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let seg = last_segment(recv);
    let has_args = !args.is_empty() || !raw_args.is_empty();
    let raw0 = raw_args.first().copied().unwrap_or("");
    match m {
        // RazorEngine (`Engine.Razor.RunCompile(tpl, key, ...)` / `Razor.Parse(tpl, model)`).
        "RunCompile" if seg == "Razor" || lower_contains_any(recv, &["razorengine", "razor"]) => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template source reaches RazorEngine RunCompile (SSTI).",
                SinkArgScope::Index(0),
            );
        }
        "Parse" if seg == "Razor" => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template source reaches RazorEngine Razor.Parse (SSTI).",
                SinkArgScope::Index(0),
            );
        }
        // RazorLight (`CompileRenderStringAsync(key, content, model)`).
        "CompileRenderStringAsync" => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template content reaches RazorLight CompileRenderStringAsync (SSTI).",
                SinkArgScope::Index(1),
            );
        }
        "CompileTemplateAsync" if lower_contains_any(recv, &["razorlight", "engine"]) => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template reaches RazorLight CompileTemplateAsync (SSTI).",
                SinkArgScope::Index(0),
            );
        }
        // Scriban & DotLiquid (`Template.Parse(src)` / `Template.ParseLiquid(src)`).
        "Parse" | "ParseLiquid" if seg == "Template" => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template source reaches Scriban/DotLiquid Template.Parse (SSTI).",
                SinkArgScope::Index(0),
            );
        }
        // Fluid (`FluidParser.Parse(src)` / `TryParse(src, out ...)`).
        "Parse" | "TryParse"
            if type_or_recv_is(recv_type, recv, &["FluidParser"])
                || lower_contains_any(seg, &["fluid"]) =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template source reaches Fluid FluidParser.Parse (SSTI).",
                SinkArgScope::Index(0),
            );
        }
        // Handlebars.Net (`Handlebars.Compile(tpl)`).
        "Compile" if seg == "Handlebars" || lower_contains_any(seg, &["handlebars"]) => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template source reaches Handlebars.Net Compile (SSTI).",
                SinkArgScope::Index(0),
            );
        }
        // Stubble (`stubble.Render(tpl, view)`).
        "Render" | "RenderAsync"
            if type_or_recv_is(
                recv_type,
                recv,
                &["StubbleVisitorRenderer", "IStubbleRenderer"],
            ) || lower_contains_any(seg, &["stubble"]) =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted template source reaches Stubble Render (SSTI).",
                SinkArgScope::Index(0),
            );
        }
        // Roslyn CSharpScript (`CSharpScript.EvaluateAsync` / `RunAsync` / `Create`).
        "EvaluateAsync" | "RunAsync" | "Create" if seg == "CSharpScript" => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted C# code reaches Roslyn CSharpScript execution.",
                SinkArgScope::Index(0),
            );
        }
        // Jint (`Engine.Execute` / `Evaluate`) & ClearScript (`V8ScriptEngine.Execute` / `Evaluate`).
        "Execute" | "Evaluate" | "ExecuteCommand"
            if type_or_recv_is(
                recv_type,
                recv,
                &[
                    "JintEngine",
                    "V8ScriptEngine",
                    "JScriptEngine",
                    "VBScriptEngine",
                    "ScriptEngine",
                ],
            ) || lower_contains_any(
                seg,
                &["jint", "jsengine", "v8", "clearscript", "scriptengine"],
            ) || (seg == "Engine" && !lower_contains_any(recv, &["razor", "rule"])) =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted script reaches Jint/ClearScript JavaScript engine execution.",
                SinkArgScope::Index(0),
            );
        }
        // NLua (`lua.DoString(code)` / `lua.DoFile(path)`).
        "DoString" | "DoFile"
            if type_or_recv_is(recv_type, recv, &["Lua"]) || lower_contains_any(seg, &["lua"]) =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted Lua script reaches NLua DoString/DoFile.",
                SinkArgScope::Index(0),
            );
        }
        // DynamicExpresso (`interpreter.Eval(expr)` / `interpreter.Parse(expr)`).
        "Eval" | "Parse" | "ParseAsDelegate"
            if type_or_recv_is(recv_type, recv, &["Interpreter"])
                || lower_contains_any(seg, &["interpreter", "expresso"]) =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted expression reaches DynamicExpresso Interpreter.Eval/Parse.",
                SinkArgScope::Index(0),
            );
        }
        // System.Linq.Dynamic.Core (`DynamicExpressionParser.ParseLambda` / `DynamicQueryableExtensions`).
        "ParseLambda" if seg == "DynamicExpressionParser" => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted expression reaches System.Linq.Dynamic.Core ParseLambda.",
                SinkArgScope::All,
            );
        }
        "Where" | "OrderBy" | "Select" if seg == "DynamicQueryableExtensions" => {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted dynamic LINQ expression reaches System.Linq.Dynamic.Core.",
                SinkArgScope::Index(1),
            );
        }
        "Where" | "OrderBy"
            if has_args
                && type_or_recv_is(recv_type, recv, &["IQueryable", "DynamicQueryable"])
                && raw0.contains('"')
                && !raw0.contains("=>") =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted dynamic LINQ string expression reaches IQueryable.Where/OrderBy.",
                SinkArgScope::Index(0),
            );
        }
        // Playwright.NET / PuppeteerSharp JS evaluation (`page.EvaluateAsync` / `EvaluateExpressionAsync`).
        "EvaluateAsync" | "EvaluateExpressionAsync" | "EvaluateFunctionAsync"
            if type_or_recv_is(recv_type, recv, &["IPage", "Page", "IFrame", "Frame"])
                || lower_contains_any(seg, &["page", "frame"]) =>
        {
            return hit(
                "CWE-94",
                RULE_CODE,
                "Tainted JavaScript reaches Playwright/PuppeteerSharp page evaluation.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }
    // NCalc (`new NCalc.Expression(expr)` / `new AsyncExpression(expr)`).
    if is_ctor_of(func_txt, m, &["AsyncExpression"])
        || (is_ctor_of(func_txt, m, &["Expression"]) && func_txt.contains("NCalc"))
    {
        return hit(
            "CWE-94",
            RULE_CODE,
            "Tainted expression reaches NCalc Expression evaluation.",
            SinkArgScope::Index(0),
        );
    }
    None
}
