using ServiceStack;
using Vineyard;

var builder = WebApplication.CreateBuilder(args);
builder.Services.AddServiceStack(typeof(WineService).Assembly);

var app = builder.Build();
app.UseServiceStack(new AppHost(), options => options.MapEndpoints());
app.MapGet("/health", () => "ok");
app.Run();
