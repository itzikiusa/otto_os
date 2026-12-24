# Prints the routes of the API class; a part in brackets gives one line with and one without it.
# Writes repeated.json: routes stated again under a method and path that an earlier one already answers.
require 'bundler/setup'
require 'json'
require_relative 'config/environment'

def forms(text)
  return [text] unless (m = text.match(/\(([^()]*)\)/))

  [*forms(m.pre_match + m.post_match), *forms(m.pre_match + m[1] + m.post_match)]
end

if ARGV[0] == 'raw'
  Pond::Root.routes.each { |r| p [r.request_method, r.path, r.version, r.requirements] }
  exit
end

seen = {}
repeated = []
Pond::Root.routes.each do |route|
  verb = route.request_method.to_s
  verb = 'ANY' if verb == '*'
  Array(route.version || [nil]).flatten.each do |version|
    forms(route.path.sub(/\((\.:format|\.json|\.\w+)\)\z/, '')).each do |form|
      path = form.sub(':version', version.to_s).gsub(/:(\w+)/, '{\1}').gsub(/\*(\w+)/, '{*\1}').sub('/?{', '/{').squeeze('/')
      path = path.chomp('/') if path.length > 1
      if seen[[verb, path]]
        file, line = route.app.source.source_location
        repeated << { method: verb, path: path, raw_path: route.path, kind: 'repeated', file: file.delete_prefix("#{Dir.pwd}/"), line: line } if seen[[verb, path]] != route
        next
      end

      seen[[verb, path]] = route
      # What is mounted or not anchored answers at the address itself, too.
      puts [verb, path.sub(%r{/\{\*\w+\}\z}, ''), 'implicit', ''].join("\t") if form.match?(%r{/\?\*\w+\z})
      puts [verb, path, path.match?(/unknown|metrics/) ? 'implicit' : '', ''].join("\t")
    end
  end
end
File.write('repeated.json', JSON.generate(repeated))
