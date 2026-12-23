using Nancy.Owin;

var builder = WebApplication.CreateBuilder(args);
builder.WebHost.ConfigureKestrel(o => o.AllowSynchronousIO = true);
var app = builder.Build();
app.UseOwin(x => x.UseNancy());
app.Run();
