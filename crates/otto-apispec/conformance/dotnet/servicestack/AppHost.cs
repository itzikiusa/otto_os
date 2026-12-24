using ServiceStack;
using ServiceStack.Web;

namespace Vineyard;

public class AppHost() : AppHostBase("Vineyard", typeof(WineService).Assembly)
{
    public override void Configure()
    {
        SetConfig(new HostConfig { DefaultContentType = MimeTypes.Json });

        // Routes in code, for request types without an attribute.
        Routes.Add<Harvest>("/harvest/{Year}", "GET")
            .Add<Harvest>("/harvest", "POST");
        Routes.Add<Hook>(Environment.GetEnvironmentVariable("APP_HOOK_PATH"), "POST");
    }
}

/// <summary>A fixed token instead of an auth provider.</summary>
public class TokenAttribute : RequestFilterAttribute
{
    public override void Execute(IRequest req, IResponse res, object requestDto)
    {
        if (req.GetHeader("Authorization") == "Bearer letmein") return;
        res.StatusCode = 401;
        res.AddHeader("WWW-Authenticate", "Bearer");
        res.EndRequest();
    }
}
