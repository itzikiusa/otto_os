class TreesController < ApplicationController
  skip_before_action :authenticate, only: %i[index show neighbours]

  TREE = { id: 1, kind: 'Elstar', height: 2.5 }.freeze

  # GET /v2/trees
  def index
    render json: [TREE]
  end

  # GET /v2/trees/1
  def show
    render json: TREE.merge(id: Integer(params[:id]))
  end

  # POST /v2/trees
  def create
    render json: TREE.merge(tree_params.to_h.symbolize_keys), status: :created
  end

  # PATCH/PUT /v2/trees/1
  def update
    render json: TREE.merge(tree_params.to_h.symbolize_keys)
  end

  # DELETE /v2/trees/1
  def destroy
  end

  def neighbours
    render json: []
  end

  private

  def tree_params
    params.expect(tree: %i[kind height])
  end
end
