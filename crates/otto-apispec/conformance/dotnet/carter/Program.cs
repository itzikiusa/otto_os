using Carter;
using Microsoft.AspNetCore.Authentication;
using Trails;

var builder = WebApplication.CreateBuilder(args);
builder.Services.AddAuthentication("Token").AddScheme<AuthenticationSchemeOptions, TokenHandler>("Token", null);
builder.Services.AddAuthorization();
builder.Services.AddCarter();

var app = builder.Build();
app.UseAuthentication();
app.UseAuthorization();
app.MapGroup("/api").MapCarter();
app.Run();
