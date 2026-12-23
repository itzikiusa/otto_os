using Asp.Versioning;
using Microsoft.AspNetCore.Mvc.ApplicationModels;
using Orchard.Infrastructure;

var builder = WebApplication.CreateBuilder(args);

builder.Services.AddControllers(options =>
{
    options.Conventions.Add(new RouteTokenTransformerConvention(new KebabCase()));
});
builder.Services.AddApiVersioning(options =>
{
    options.DefaultApiVersion = new ApiVersion(1, 0);
    options.AssumeDefaultVersionWhenUnspecified = true;
}).AddMvc().AddApiExplorer(o => o.GroupNameFormat = "'v'V");
builder.Services.AddAuthentication("Token").AddScheme<TokenOptions, TokenHandler>("Token", null);
builder.Services.AddAuthorization(o => o.AddPolicy("growers", p => p.RequireAuthenticatedUser()));
builder.Services.AddOpenApi();

var app = builder.Build();

app.MapOpenApi();
app.UseAuthentication();
app.UseAuthorization();
app.MapControllers();
app.MapControllerRoute("areas", "{area:exists}/{controller=Board}/{action=Index}/{id?}");
app.MapControllerRoute("default", "{controller=Home}/{action=Index}/{id?}");
app.Run();
