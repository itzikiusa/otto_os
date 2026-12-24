class HarboursController < ApplicationController
  def index
    respond_to do |format|
      format.html { render html: '<ul></ul>'.html_safe }
      format.json { render json: [{ name: 'North' }] }
    end
  end
end
