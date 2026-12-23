//! One small invented program per framework.

use std::collections::HashSet;

use super::parse::Ruby;
use super::read_program;
use crate::langs::tokens::check::{answer, fields, mime, needs, op, params, routes, statuses};
use crate::langs::Found;
use crate::model::{Auth, Op, Request, Scheme};
use serde_json::Value;

fn read(files: &[(&str, &str)], views: &[&str]) -> Found {
    let mut r = Ruby::default();
    for (rel, text) in files {
        r.add_file(rel, text);
    }
    let views: HashSet<String> = views.iter().map(|v| (*v).to_owned()).collect();
    read_program(r, &views)
}

#[test]
fn rails_routes_and_controllers() {
    let found = read(
        &[
            (
                "config/routes.rb",
                r#"
Rails.application.routes.draw do
  root "home#index"
  concern :noted do
    resources :notes, only: [:index]
  end
  get "/about", to: "home#about"
  get "/old", to: redirect("/about")
  namespace :api do
    scope "/v1", module: "v1" do
      resources :posts, except: %i[new edit], constraints: { id: /\d+/ }, concerns: :noted do
        member { post :publish }
        get :recent, on: :collection
        resources :comments, shallow: true, only: [:create, :destroy]
      end
      resource :profile, only: %w[show update]
    end
  end
  match "/ping(/:who)", to: "home#ping", via: [:get, :post]
  %w[a b].each { |x| get "/letters/#{x}", to: "home#about" }
  get "files/*path", to: "home#about"
  mount Admin::Tool => "/tool"
end
"#,
            ),
            (
                "db/schema.rb",
                r#"
ActiveRecord::Schema[7.1].define(version: 2024) do
  create_table "posts", force: :cascade do |t|
    t.string "title", null: false
    t.integer "views"
    t.index ["title"]
  end
end
"#,
            ),
            (
                "app/models/post.rb",
                "class Post < ApplicationRecord\n  has_many :comments\nend\n",
            ),
            (
                "app/controllers/application_controller.rb",
                r#"
class ApplicationController < ActionController::API
  before_action :check_key
  private
  def check_key
    authenticate_or_request_with_http_token { |t, _| t == "x" }
  end
end
"#,
            ),
            (
                "app/controllers/home_controller.rb",
                r#"
class HomeController < ApplicationController
  skip_before_action :check_key
  def index; end
  def about
    render plain: "x"
  end
  def ping = head(:no_content)
end
"#,
            ),
            (
                "app/controllers/api/v1/posts_controller.rb",
                r#"
module Api
  module V1
    class PostsController < ApplicationController
      before_action :set_post, only: %i[show update destroy publish]

      # Lists posts.
      def index
        posts = Post.all.page(params[:page])
        render json: posts
      end

      def show
        render json: @post
      end

      def create
        @post = Post.new(post_params)
        if @post.save
          render json: @post, status: :created
        else
          render json: { errors: @post.errors.full_messages }, status: :unprocessable_entity
        end
      end

      def destroy
        @post.destroy
        head :no_content
      end

      private

      def set_post
        @post = Post.find(params[:id])
      end

      def post_params
        params.require(:post).permit(:title, tags: [])
      end
    end
  end
end
"#,
            ),
        ],
        &["home/index.html.erb"],
    );
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/v1/comments/{id}",
            "DELETE /api/v1/posts/{id}",
            "GET /",
            "GET /about",
            "GET /api/v1/posts",
            "GET /api/v1/posts/recent",
            "GET /api/v1/posts/{id}",
            "GET /api/v1/posts/{post_id}/notes",
            "GET /api/v1/profile",
            "GET /files/{path}",
            "GET /letters/a",
            "GET /letters/b",
            "GET /old",
            "GET /ping",
            "GET /ping/{who}",
            "PATCH /api/v1/posts/{id}",
            "PATCH /api/v1/profile",
            "POST /api/v1/posts",
            "POST /api/v1/posts/{id}/publish",
            "POST /api/v1/posts/{post_id}/comments",
            "POST /ping",
            "POST /ping/{who}",
            "PUT /api/v1/posts/{id}",
            "PUT /api/v1/profile",
        ]
    );
    assert_eq!(found.needs_look.len(), 1);
    let index = op(&found, "GET", "/api/v1/posts");
    assert_eq!(index.handler, "Api::V1::PostsController#index");
    assert_eq!(index.summary.as_deref(), Some("Lists posts"));
    assert_eq!(params(index), ["query:page?"]);
    assert_eq!(answer(&found, index, 200), ["id", "title", "views"]);
    assert!(needs(index, &Scheme::Bearer));
    let show = op(&found, "GET", "/api/v1/posts/{id}");
    assert_eq!(statuses(show), [200, 401, 404]);
    assert_eq!(show.params[0].schema["type"], "integer");
    assert_eq!(answer(&found, show, 200), ["id", "title", "views"]);
    let create = op(&found, "POST", "/api/v1/posts");
    assert_eq!(statuses(create), [201, 401, 422]);
    assert_eq!(fields(&found, create), ["post"]);
    assert_eq!(answer(&found, create, 422), ["errors"]);
    let home = op(&found, "GET", "/");
    assert!(matches!(home.auth, Auth::None));
    assert_eq!(home.replies[0].mime.as_deref(), Some("text/html"));
    assert_eq!(statuses(op(&found, "GET", "/ping")), [204]);
    assert_eq!(statuses(op(&found, "GET", "/old")), [301]);
}

#[test]
fn sinatra_apps_and_config() {
    let found = read(
        &[
            (
                "config.ru",
                "require './app'\nmap '/api' do\n  run Shop::Api\nend\nrun Shop::Web.new\n",
            ),
            (
                "app.rb",
                r#"
require 'sinatra/base'
require 'sinatra/namespace'
module Shop
  class Base < Sinatra::Base
    get('/health') { 'ok' }
  end
  class Api < Base
    register Sinatra::Namespace
    before { content_type :json }
    namespace '/v1' do
      before do
        halt 401, { error: 'no' }.to_json unless request.env['HTTP_X_API_KEY'] == 'x'
      end
      get '/items/?' do
        page = params['page']
        { page: 1, items: [] }.to_json
      end
      post '/items' do
        data = JSON.parse(request.body.read)
        name = data['name']
        status 201
        { id: 1 }.to_json
      end
      delete('/items/:id') { status 204 }
    end
  end
  class Web < Base
    get '/hello/:name' do |name|
      erb :hello
    end
    get %r{/n/(?<num>\d+)} do
      redirect '/'
    end
  end
end
"#,
            ),
        ],
        &[],
    );
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/v1/items/{id}",
            "GET /api/health",
            "GET /api/v1/items",
            "GET /health",
            "GET /hello/{name}",
            "GET /n/{num}",
            "POST /api/v1/items",
        ]
    );
    let list = op(&found, "GET", "/api/v1/items");
    assert_eq!(answer(&found, list, 200), ["items", "page"]);
    assert_eq!(statuses(list), [200, 401]);
    assert!(needs(list, &Scheme::Header("X-Api-Key".to_owned())));
    let add = op(&found, "POST", "/api/v1/items");
    assert_eq!(mime(add), "application/json");
    assert_eq!(fields(&found, add), ["name"]);
    assert_eq!(statuses(add), [201, 401]);
    assert_eq!(statuses(op(&found, "GET", "/n/{num}")), [302]);
    let hello = op(&found, "GET", "/hello/{name}");
    assert_eq!(hello.replies[0].mime.as_deref(), Some("text/html"));
}

#[test]
fn grape_versions_params_and_mounts() {
    let found = read(
        &[(
            "api.rb",
            r#"
module Twitter
  class Status < Grape::Entity
    expose :id, documentation: { type: 'Integer' }
    expose :text, as: :body
    expose :user, using: User do |s| s.user end
  end
  class Statuses < Grape::API
    helpers do
      def check!
        error!('401 Unauthorized', 401) unless headers['Authorization'] =~ /^Bearer /
      end
    end
    resource :statuses do
      desc 'All of them.', success: Twitter::Status, failure: [[404, 'None']]
      params do
        optional :limit, type: Integer, values: 1..50, default: 10
      end
      get :recent do
        present Status.all, with: Twitter::Status
      end
      route_param :id, type: Integer do
        get { present Status.find(params[:id]), with: Twitter::Status }
        params { requires :text, type: String, desc: 'The text' }
        put { check!; { ok: true } }
      end
      params do
        requires :text, type: String
        optional :place, type: Hash do
          requires :lat, type: Float
        end
      end
      post { check!; status 202; { id: 1 } }
      delete(':id') { body false }
    end
  end
  class API < Grape::API
    version 'v1', using: :path
    format :json
    prefix :api
    mount Statuses
    mount Statuses => '/again'
    route :any, '*rest' do
      error!('gone', 410)
    end
  end
end
"#,
        )],
        &[],
    );
    assert_eq!(
        routes(&found),
        [
            "ANY /api/v1/{rest}",
            "DELETE /again/api/v1/statuses/{id}",
            "DELETE /api/v1/statuses/{id}",
            "GET /again/api/v1/statuses/recent",
            "GET /again/api/v1/statuses/{id}",
            "GET /api/v1/statuses/recent",
            "GET /api/v1/statuses/{id}",
            "POST /again/api/v1/statuses",
            "POST /api/v1/statuses",
            "PUT /again/api/v1/statuses/{id}",
            "PUT /api/v1/statuses/{id}",
        ]
    );
    let recent = op(&found, "GET", "/api/v1/statuses/recent");
    assert_eq!(params(recent), ["query:limit?"]);
    assert_eq!(recent.params[0].schema["maximum"], 50);
    assert_eq!(answer(&found, recent, 200), ["body", "id", "user"]);
    assert_eq!(statuses(recent), [200, 404]);
    let one = op(&found, "GET", "/api/v1/statuses/{id}");
    assert_eq!(one.params[0].schema["type"], "integer");
    let post = op(&found, "POST", "/api/v1/statuses");
    assert_eq!(fields(&found, post), ["place", "text"]);
    assert_eq!(statuses(post), [202, 401]);
    assert!(needs(post, &Scheme::Bearer));
    assert_eq!(
        statuses(op(&found, "DELETE", "/api/v1/statuses/{id}")),
        [204]
    );
}

#[test]
fn classic_sinatra_and_others() {
    let classic = read(
        &[(
            "app.rb",
            "require 'sinatra'\nget '/' do\n  'hi'\nend\nget PATH do\nend\n",
        )],
        &[],
    );
    assert_eq!(routes(&classic), ["GET /"]);
    assert_eq!(classic.needs_look[0].line, 5);
    let other = read(
        &[("tiny.rb", "app = Tiny.new\napp.get('/x/:id') { |r| 'y' }\n")],
        &[],
    );
    assert_eq!(routes(&other), ["GET /x/{id}"]);
    assert_eq!(other.ops[0].framework, "generic");
}

/// The schema of one field of an answer.
fn part<'f>(found: &'f Found, o: &'f Op, status: i64, name: &str) -> &'f Value {
    let schema = o
        .replies
        .iter()
        .find(|r| r.status == Some(status))
        .and_then(|r| r.schema.as_ref());
    let schema = schema.unwrap_or(&Value::Null);
    let to = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.rsplit('/').next());
    let schema = to
        .and_then(|n| found.components.schemas.get(n))
        .unwrap_or(schema);
    &schema["properties"][name]
}

fn sent(o: &Op, status: i64) -> Option<&str> {
    o.replies
        .iter()
        .find(|r| r.status == Some(status))?
        .mime
        .as_deref()
}

/// The media types of the bodies that can be sent.
fn bodies(o: &Op) -> Vec<&str> {
    match &o.request {
        Request::Bodies { bodies, .. } => bodies.iter().map(|b| b.mime.as_str()).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn rails_words_engines_and_values() {
    let found = read(
        &[
            (
                "config/initializers/inflections.rb",
                "ActiveSupport::Inflector.inflections(:en) { |inflect| inflect.irregular 'cactus', 'cacti' }",
            ),
            (
                "engines/water/lib/engine.rb",
                "module Water\n  class Engine < ::Rails::Engine\n    isolate_namespace Water\n  end\nend",
            ),
            (
                "engines/water/config/routes.rb",
                "Water::Engine.routes.draw do\n  resources :tanks, only: :index\nend",
            ),
            (
                "engines/water/app/controllers/water/tanks_controller.rb",
                r#"
module Water
  class TanksController < ActionController::API
    def index
      render json: [{ litres: 2.5 }]
    end
  end
end
"#,
            ),
            (
                "config/routes.rb",
                r#"
Rails.application.routes.draw do
  resources :cacti, path_names: { new: 'plant', edit: 'repot' }, only: %i[new edit update] do
    get :spines
    put :photo, on: :member
  end
  get 'labels/:name', to: 'cacti#label', format: true
  get ENV.fetch('ATOM_PATH', '/atom'), to: 'cacti#label'
  constraints subdomain: 'growers' do
    get 'prices', to: 'cacti#label'
  end
  get 'past', to: redirect('/', status: 302)
  mount Water::Engine, at: '/water'
  mount ->(_env) { [200, { 'content-type' => 'text/plain' }, ['fine']] }, at: '/pulse'
end
"#,
            ),
            (
                "app/controllers/cacti_controller.rb",
                r#"
class CactiController < ApplicationController
  PLAIN = { id: 1, name: 'Opuntia', height: 1.5, spiny: true, soils: ['sand'] }.freeze
  before_action :load, only: :update
  def update
    render json: @cactus
  end
  def spines
    render json: { cactus: params[:cactus_id], page: params[:page].to_i, by: request.headers['X-By'] }
  end
  def photo
    render json: { file: params[:photo].original_filename, about: params[:about] }
  end
  def label
    render json: tag(name: params[:name])
  end
  private
  def load
    @cactus = PLAIN.merge(name: params.dig(:cactus, :name))
  end
  def tag(more = {})
    { size: 3 }.merge(more)
  end
end
"#,
            ),
        ],
        &[],
    );
    assert_eq!(
        routes(&found),
        [
            "ANY /pulse",
            "GET /atom",
            "GET /cacti/plant",
            "GET /cacti/{cactus_id}/spines",
            "GET /cacti/{id}/repot",
            "GET /labels/{name}.{format}",
            "GET /past",
            "GET /prices",
            "GET /water/tanks",
            "PATCH /cacti/{id}",
            "PUT /cacti/{id}",
            "PUT /cacti/{id}/photo",
        ]
    );
    assert!(found.needs_look.is_empty(), "{:?}", found.needs_look);
    assert_eq!(
        answer(&found, op(&found, "GET", "/water/tanks"), 200),
        ["litres"]
    );
    assert_eq!(
        op(&found, "GET", "/prices").host.as_deref(),
        Some("growers.{domain}")
    );
    assert_eq!(sent(op(&found, "GET", "/past"), 302), Some("text/html"));
    assert_eq!(sent(op(&found, "ANY", "/pulse"), 200), Some("text/plain"));
    let update = op(&found, "PATCH", "/cacti/{id}");
    assert_eq!(
        bodies(update),
        ["application/json", "application/x-www-form-urlencoded"]
    );
    assert_eq!(fields(&found, update), ["cactus"]);
    assert_eq!(
        answer(&found, update, 200),
        ["height", "id", "name", "soils", "spiny"]
    );
    assert_eq!(part(&found, update, 200, "height")["type"], "number");
    let spines = op(&found, "GET", "/cacti/{cactus_id}/spines");
    assert_eq!(params(spines), ["header:X-By?", "query:page?"]);
    assert_eq!(part(&found, spines, 200, "cactus")["type"], "string");
    assert_eq!(part(&found, spines, 200, "page")["type"], "integer");
    let photo = op(&found, "PUT", "/cacti/{id}/photo");
    assert_eq!(bodies(photo), ["multipart/form-data"]);
    assert_eq!(fields(&found, photo), ["about", "photo"]);
    let label = op(&found, "GET", "/labels/{name}.{format}");
    assert_eq!(answer(&found, label, 200), ["name", "size"]);
}

#[test]
fn sinatra_conditions_middleware_and_bodies() {
    let found = read(
        &[
            (
                "config.ru",
                "require_relative 'app'\nmap '/back' do\n  use NeedsKey\n  run Back\nend\nrun Front",
            ),
            (
                "app.rb",
                r#"
require 'sinatra/base'
class NeedsKey
  def initialize(app)
    @app = app
  end
  def call(env)
    return [401, {}, []] unless env['HTTP_X_API_KEY'] == 'x'
    @app.call(env)
  end
end
class Back < Sinatra::Base
  get('/') { json open: true }
end
class Front < Sinatra::Base
  set(:signed) { |on| condition { halt 401, json(error: 'no') if on && request.env['HTTP_AUTHORIZATION'] != 'Bearer x' } }
  helpers do
    def sent
      JSON.parse(request.body.read)
    rescue JSON::ParserError
      halt 400, json(error: 'bad')
    end
  end
  before('/inner*') { halt 401 unless request.env['HTTP_AUTHORIZATION'] == 'Bearer x' }
  get('/inner/a') { 'a' }
  post '/jars', signed: true do
    data = sent
    status 201
    json size: 2, name: data['name']
  end
  post('/lids') { json lid: params['lid'] }
  put('/jars/:id/label') { json file: params[:label][:filename], id: params[:id] }
  get('/jars/:id') { |id| json id: id, pieces: [id] * 2 }
  get('/sheet', provides: 'csv') { 'a,b' }
  get('/print') { send_file File.join(__dir__, 'print.pdf') }
  get('/late', host_name: 'late.example') { redirect '/jars', 303 }
  get(%r{/no/(\d+)}) { json no: params['captures'].first }
end
"#,
            ),
        ],
        &[],
    );
    assert_eq!(
        routes(&found),
        [
            "GET /back",
            "GET /inner/a",
            "GET /jars/{id}",
            "GET /late",
            "GET /no/{param1}",
            "GET /print",
            "GET /sheet",
            "POST /jars",
            "POST /lids",
            "PUT /jars/{id}/label",
        ]
    );
    assert!(found.needs_look.is_empty(), "{:?}", found.needs_look);
    let number = op(&found, "GET", "/no/{param1}");
    assert_eq!(params(number), ["path:param1"]);
    assert_eq!(answer(&found, number, 200), ["no"]);
    assert!(needs(
        op(&found, "GET", "/back"),
        &Scheme::Header("X-Api-Key".to_owned())
    ));
    assert!(needs(op(&found, "GET", "/inner/a"), &Scheme::Bearer));
    let jars = op(&found, "POST", "/jars");
    assert!(needs(jars, &Scheme::Bearer));
    assert_eq!(statuses(jars), [201, 400, 401]);
    assert_eq!(bodies(jars), ["application/json"]);
    assert_eq!(fields(&found, jars), ["name"]);
    assert_eq!(answer(&found, jars, 201), ["name", "size"]);
    assert_eq!(sent(jars, 400), Some("application/json"));
    assert_eq!(
        bodies(op(&found, "POST", "/lids")),
        ["application/x-www-form-urlencoded"]
    );
    assert_eq!(
        bodies(op(&found, "PUT", "/jars/{id}/label")),
        ["multipart/form-data"]
    );
    let one = op(&found, "GET", "/jars/{id}");
    assert_eq!(part(&found, one, 200, "id")["type"], "string");
    assert_eq!(part(&found, one, 200, "pieces")["items"]["type"], "string");
    assert_eq!(sent(op(&found, "GET", "/sheet"), 200), Some("text/csv"));
    assert_eq!(
        sent(op(&found, "GET", "/print"), 200),
        Some("application/pdf")
    );
    let late = op(&found, "GET", "/late");
    assert_eq!(late.host.as_deref(), Some("late.example"));
    assert_eq!(statuses(late), [303]);
}

#[test]
fn grape_settings_strategies_and_shapes() {
    let found = read(
        &[(
            "api.rb",
            r#"
module Bakery
  module Views
    class Loaf < Grape::Entity
      expose :id, documentation: { type: 'Integer' }
      expose :weight, documentation: { type: 'Float' }
    end
  end
  class Passes
    def call(env)
      return [401, {}, []] unless env['HTTP_AUTHORIZATION'] == 'Bearer x'
      @app.call(env)
    end
  end
  Grape::Middleware::Auth::Strategies.add(:passes, Passes, ->(_) { [] })
  Pulse = ->(_env) { [200, { 'content-type' => 'text/plain' }, ['ok']] }
  class Signs < Grape::API
    get(:sign) { { about: configuration[:about] } }
    given configuration[:loud] do
      get(:horn) { { loud: true } }
    end
  end
  class Vault < Grape::API
    auth :passes
    get(:gold) { { bars: 2 } }
  end
  class Loaves < Grape::API
    version 'v3', using: :accept_version_header, strict: true
    LOAF = { id: 1, weight: 0.5 }.freeze
    get(:loaves) { present [LOAF] * 2, with: Views::Loaf }
    params do
      requires :pay, type: Hash, oneof: [
        proc { requires :cash, type: Integer },
        proc { requires :card, type: String }
      ]
      optional :note, type: String
    end
    route %w[PUT POST], 'orders' do
      { note: params[:note] }
    end
    get('crumbs', anchor: false) { {} }
    query('find') { [] }
    get(:gone) { redirect '/loaves', permanent: true }
  end
  class All < Grape::API
    format :json
    mount Signs, with: { about: 'x', loud: false }
    mount({ Signs => '/b' }, with: { about: 'y', loud: true })
    mount Vault
    mount Loaves
    mount Pulse => '/pulse'
  end
end
"#,
        )],
        &[],
    );
    assert_eq!(
        routes(&found),
        [
            "ANY /pulse",
            "GET /b/horn",
            "GET /b/sign",
            "GET /crumbs/{path}",
            "GET /gold",
            "GET /gone",
            "GET /loaves",
            "GET /sign",
            "POST /orders",
            "PUT /orders",
            "QUERY /find",
        ]
    );
    assert!(found.needs_look.is_empty(), "{:?}", found.needs_look);
    assert!(needs(op(&found, "GET", "/gold"), &Scheme::Bearer));
    assert_eq!(
        part(&found, op(&found, "GET", "/sign"), 200, "about")["type"],
        "string"
    );
    let all = op(&found, "GET", "/loaves");
    assert_eq!(params(all), ["header:Accept-Version"]);
    assert_eq!(answer(&found, all, 200), ["id", "weight"]);
    let post = op(&found, "POST", "/orders");
    assert_eq!(statuses(post), [201]);
    assert_eq!(
        bodies(post),
        ["application/json", "application/x-www-form-urlencoded"]
    );
    assert_eq!(part(&found, post, 201, "note")["type"], "string");
    assert_eq!(statuses(op(&found, "PUT", "/orders")), [200]);
    assert_eq!(sent(op(&found, "GET", "/gone"), 301), Some("text/plain"));
}

#[test]
fn rails_devise() {
    let found = read(
        &[
            (
                "config/routes.rb",
                r#"
Rails.application.routes.draw do
  devise_for :gardeners, path: 'team', path_names: { sign_in: 'enter', sign_up: 'join' },
             controllers: { sessions: 'team/sessions' }, skip: [:passwords]
  scope '/v1' do
    devise_for :guests, only: :sessions, sign_out_via: [:get, :delete]
  end
  devise_for :ghosts
  mount_plant_auth_for 'Gardener'
end
"#,
            ),
            (
                "app/models/gardener.rb",
                r#"
class Gardener < ApplicationRecord
  devise :database_authenticatable, :registerable, :recoverable, :trackable
  devise :lockable, :confirmable, :omniauthable, unlock_strategy: :time, omniauth_providers: %i[moss]
end
"#,
            ),
            (
                "app/models/guest.rb",
                "class Guest < ApplicationRecord\n  include Enters\nend\n",
            ),
            (
                "app/models/concerns/enters.rb",
                "module Enters\n  included do\n    devise :database_authenticatable, :confirmable\n  end\nend\n",
            ),
            (
                "app/controllers/team/sessions_controller.rb",
                "class Team::SessionsController < Devise::SessionsController\n  def create\n    render json: { ok: true }\n  end\nend\n",
            ),
        ],
        &[],
    );
    let want = [
        "DELETE /team",
        "DELETE /team/sign_out",
        "DELETE /v1/guests/sign_out",
        "GET /team/auth/moss/callback",
        "GET /team/cancel",
        "GET /team/confirmation",
        "GET /team/confirmation/new",
        "GET /team/edit",
        "GET /team/enter",
        "GET /team/join",
        "GET /v1/guests/sign_in",
        "GET /v1/guests/sign_out",
        "PATCH /team",
        "POST /team",
        "POST /team/auth/moss",
        "POST /team/auth/moss/callback",
        "POST /team/confirmation",
        "POST /team/enter",
        "POST /v1/guests/sign_in",
        "PUT /team",
    ];
    assert_eq!(routes(&found), want);
    assert_eq!(
        part(&found, op(&found, "POST", "/team/enter"), 200, "ok")["type"],
        "boolean"
    );
    let looks: Vec<u32> = found.needs_look.iter().map(|l| l.line).collect();
    assert_eq!(looks, [8, 9]);
}

#[test]
fn grape_with_names_made_of_names_and_shared_params() {
    let found = read(
        &[
            (
                "app/api/mount.rb",
                r#"
module Shop
  class Mount < Grape::API
    VERSION = "v2"
    PREFIX = "/shop"
    prefix File.join(PREFIX.delete_prefix("/"), VERSION).freeze
    mount Shop::Pens
  end
end
"#,
            ),
            (
                "app/api/pens.rb",
                r#"
module Shop
  OPTIONAL = { size: { type: Integer, desc: -> { "x" } } }.freeze
  class Pens < Grape::API
    helpers do
      params :new_pen do
        OPTIONAL.each do |key, params|
          optional key, params
        end
      end
      params :old_pen do
        OPTIONAL.each { |key, params| optional key, params.except(:desc) }
      end
    end
    namespace :pens do
      params { use :new_pen }
      post("/new") { status 201 }
      KINDS = (%w[ink ball] + ["felt"]).freeze
      KINDS.each do |kind|
        get("/#{kind}") { [] }
      end
    end
  end
end
"#,
            ),
        ],
        &[],
    );
    assert_eq!(
        routes(&found),
        [
            "GET /shop/v2/pens/ball",
            "GET /shop/v2/pens/felt",
            "GET /shop/v2/pens/ink",
            "POST /shop/v2/pens/new"
        ]
    );
}

#[test]
fn rails_options_of_the_older_kind() {
    let code = r#"
Rails.application.routes.draw do
  match 'pens' => 'pens#all', :via => [:get, :post], :as => :all_pens
  scope :path => 'box', :module => 'boxes' do
    get 'top' => 'lids#top', :constraints => { :id => /\d+/ }
  end
  scope '(:locale)' do
    get 'ink', to: 'inks#one'
  end
  with_options only: [:index] do
    resources :caps
  end
end
"#;
    let found = read(&[("config/routes.rb", code)], &[]);
    assert_eq!(
        routes(&found),
        [
            "GET /box/top",
            "GET /caps",
            "GET /ink",
            "GET /pens",
            "GET /{locale}/ink",
            "POST /pens"
        ]
    );
    assert_eq!(found.needs_look.len(), 0);
}

#[test]
fn rails_helpers_from_modules_and_gems() {
    let code = r#"
Rails.application.routes.draw do
  extend PenRoutes
  concern :noted do |options|
    resources :notes, options
  end
  resources :caps, only: [] do
    concerns :noted, only: :index
  end
  use_doorkeeper scope: 'login' do
    skip_controllers :applications, :authorized_applications, :token_info
  end
  pen_pages :ink
  graph_of :pens, depth: 2
end
"#;
    let module = r#"
module PenRoutes
  def self.extended(router)
    router.instance_exec { get :pens, to: 'pens#all' }
  end
  def pen_pages(name)
    get "/pages/#{name}", to: 'pens#page'
  end
end
"#;
    let found = read(
        &[("config/routes.rb", code), ("lib/pen_routes.rb", module)],
        &[],
    );
    assert_eq!(
        routes(&found),
        [
            "DELETE /login/authorize",
            "GET /caps/{cap_id}/notes",
            "GET /login/authorize",
            "GET /login/authorize/native",
            "GET /pages/ink",
            "GET /pens",
            "POST /login/authorize",
            "POST /login/introspect",
            "POST /login/revoke",
            "POST /login/token"
        ]
    );
    let looks: Vec<u32> = found.needs_look.iter().map(|l| l.line).collect();
    assert_eq!(looks, [14]);
}

#[test]
fn rails_usual_actions_and_names_in_quotes() {
    let code = r#"
Rails.application.routes.draw do
  get 'desk' => 'desk/home#index', as: :desk
  resource :shop do
    get :index
    put 'lids', action: 'lids'
  end
  resources :pens, only: [] do
    collection { put :update }
    member { get :caps }
    get :show, on: :member
  end
end
"#;
    let found = read(&[("config/routes.rb", code)], &[]);
    let all = routes(&found);
    for one in [
        "GET /desk",
        "PUT /shop/lids",
        "PUT /pens",
        "GET /pens/{id}/caps",
        "GET /pens/{id}",
    ] {
        assert!(all.iter().any(|r| r == one), "{one} in {all:?}");
    }
    assert!(!all.iter().any(|r| r == "GET /shop/index"));
}

#[test]
fn sinatra_spaced_patterns_and_calls_to_others() {
    let code = r#"
require 'sinatra'
get %r{
  /pens/   # all of them
  (\w+)    # one
}x do |id|
  id
end
"#;
    let far = "class Far\n  def go\n    far_connection.post('/v1/token') do |r|\n      r.body = 'a'\n    end\n  end\nend\n";
    let found = read(&[("app.rb", code), ("lib/far.rb", far)], &[]);
    assert_eq!(routes(&found), ["GET /pens/{param1}"]);
}

#[test]
fn functions_and_modules_that_add_routes() {
    let sinatra = r#"
require 'sinatra/base'
module Pages
  def self.registered(app)
    app.get('/listed') { 1 }
  end
  def page(name)
    get "/pages/#{name}" do
      name
    end
  end
  def loops
    loops
  end
end
class Shop < Sinatra::Base
  register Pages
  page :pens
  loops
  def self.both(path, &block)
    get path, &block
    post path, &block
  end
  both('/both') { 'x' }
  get '/said', &method(:said)
end
"#;
    let grape = r#"
module Noted
  extend ActiveSupport::Concern
  included do
    get(:notes) { }
  end
end
module Old
  def self.included(base)
    base.class_eval do
      get(:old) { }
    end
  end
end
module Shelf
  def shelf(name)
    resource name do
      get { }
      yield if block_given?
    end
  end
end
class Root < Grape::API
  extend Shelf
  include Noted
  include Old
  shelf(:caps) { delete(:all) { } }
  scope(:quiet) { put(:ink) { } }
end
"#;
    let sinatra = read(&[("app.rb", sinatra)], &[]);
    let said = "GET /said";
    let all = routes(&sinatra);
    let rest: Vec<&String> = all.iter().filter(|r| *r != said).collect();
    assert_eq!(
        rest,
        ["GET /both", "GET /listed", "GET /pages/pens", "POST /both"]
    );
    let grape = read(&[("api.rb", grape)], &[]);
    assert_eq!(
        routes(&grape),
        [
            "DELETE /caps/all",
            "GET /caps",
            "GET /notes",
            "GET /old",
            "PUT /ink"
        ]
    );
}

#[test]
fn rails_functions_of_a_module_with_routes() {
    let main = "Rails.application.routes.draw do
  extend PenRoutes
  pen_routes
  %w[caps lids].each_with_index { |name, i| get name, to: 'x#y' }
  lost_routes
end
";
    let module = "module PenRoutes
  def pen_routes
    namespace(:shop) { resources :pens, only: :index }
  end
end
";
    let files = [("config/routes.rb", main), ("lib/pen_routes.rb", module)];
    let found = read(&files, &[]);
    assert_eq!(routes(&found), ["GET /caps", "GET /lids", "GET /shop/pens"]);
    assert_eq!(found.needs_look.len(), 1);
}
